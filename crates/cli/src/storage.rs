//! Local history maintenance never starts or connects to a daemon.
use super::{LocalHistoryEndpoint, Result, failure, line, positive};
use flint_storage::{DEFAULT_BLOB_GRACE_PERIOD, History, HistoryError};
use serde_json::json;
use std::{io::Write, time::Duration};

pub(super) enum Options {
    Check {
        json: bool,
    },
    Gc {
        apply: bool,
        grace: Duration,
        json: bool,
    },
}

pub(super) fn parse(args: &[&str]) -> Option<Options> {
    let ["gc", flags @ ..] = args else {
        return match args {
            ["check"] => Some(Options::Check { json: false }),
            ["check", "--json"] => Some(Options::Check { json: true }),
            _ => None,
        };
    };
    let (mut apply, mut grace, mut json) = (false, None, false);
    let mut flags = flags.iter().copied();
    while let Some(flag) = flags.next() {
        match flag {
            "--apply" if !apply => apply = true,
            "--json" if !json => json = true,
            "--grace-minutes" if grace.is_none() => {
                grace = Some(Duration::from_secs(
                    u64::from(positive(flags.next()?)?) * 60,
                ));
            }
            _ => return None,
        }
    }
    Some(Options::Gc {
        apply,
        grace: grace.unwrap_or(DEFAULT_BLOB_GRACE_PERIOD),
        json,
    })
}

pub(super) fn run(
    options: Options,
    endpoint: &LocalHistoryEndpoint,
    out: &mut dyn Write,
) -> Result<()> {
    let root = endpoint
        .store_directory()
        .ok_or_else(|| failure(1, "无法定位本地历史目录"))?;
    #[cfg(windows)]
    let _guard = flint_daemon::lock_directories(root)
        .map_err(|_| failure(1, "无法验证本地历史目录，请检查路径与权限"))?;

    // Even on apply, validate the existing store before a writable open can
    // create a new database. Only report_reader avoids creating WAL sidecars.
    let reader = History::report_reader(root).map_err(storage_error)?;
    match options {
        Options::Check { json } => check(&reader, json, out),
        Options::Gc { apply, grace, json } => {
            let history = if apply {
                drop(reader);
                History::open(root).map_err(storage_error)?
            } else {
                reader
            };
            gc(&history, apply, grace, json, out)
        }
    }
}

fn check(history: &History, json: bool, out: &mut dyn Write) -> Result<()> {
    let report = history.verify_integrity().map_err(storage_error)?;
    if json {
        return line(
            out,
            &json!({
                "ok": true,
                "quick_check": "ok",
                "foreign_key_check": "ok",
                "database_bytes": report.database_bytes,
                "wal_bytes": report.wal_bytes,
                "session_count": report.session_count,
                "event_count": report.event_count,
                "referenced_blobs": report.referenced_blobs,
                "orphan_blobs": report.orphan_blobs,
            }),
        );
    }
    writeln!(out, "数据库 quick_check 通过，外键 foreign_key_check 通过")?;
    writeln!(
        out,
        "数据库 {} 字节，WAL {} 字节",
        report.database_bytes, report.wal_bytes
    )?;
    writeln!(
        out,
        "会话 {}，事件 {}",
        report.session_count, report.event_count
    )?;
    writeln!(
        out,
        "引用 Blob {}，孤儿 Blob {}（未扣除宽限期）",
        report.referenced_blobs, report.orphan_blobs
    )?;

    out.flush()?;
    Ok(())
}

fn gc(
    history: &History,
    apply: bool,
    grace: Duration,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let report = history
        .prune_orphan_blobs_with_grace(!apply, grace)
        .map_err(storage_error)?;
    // A busy checkpoint does not undo successful unlinks.
    let ok = !apply || history.checkpoint_wal().is_ok();
    let checkpoint = if !apply {
        "skipped"
    } else if ok {
        "ok"
    } else {
        "failed"
    };
    let minutes = grace.as_secs() / 60;
    if json {
        line(
            out,
            &json!({
                "ok": ok,
                "dry_run": report.dry_run,
                "grace_minutes": minutes,
                "eligible_files": report.eligible_files,
                "eligible_bytes": report.eligible_bytes,
                "removed_files": report.removed_files,
                "bytes_freed": report.bytes_freed,
                "wal_checkpoint": checkpoint,
            }),
        )?;
    } else if apply {
        writeln!(
            out,
            "宽限期 {minutes} 分钟，已回收孤儿 Blob {} 个，释放 {} 字节，WAL checkpoint {checkpoint}",
            report.removed_files, report.bytes_freed
        )?;
    } else {
        writeln!(
            out,
            "只读预演，宽限期 {minutes} 分钟，可回收孤儿 Blob {} 个，预计释放 {} 字节",
            report.eligible_files, report.eligible_bytes
        )?;
    }
    out.flush()?;
    if !ok {
        return Err(failure(
            1,
            "Blob 回收已完成，但 WAL 收敛失败，请关闭其他读写连接后重试",
        ));
    }
    Ok(())
}

// SQLite errors can include user data. Only emit known diagnostics.
fn storage_error(error: HistoryError) -> Box<dyn std::error::Error> {
    failure(
        1,
        match error {
            HistoryError::Invalid("SQLite quick_check failed") => {
                "数据库完整性检查 quick_check 失败"
            }
            HistoryError::Invalid("SQLite foreign_key_check failed") => {
                "外键检查 foreign_key_check 失败"
            }
            HistoryError::Version(_) => "本地历史数据库版本不受支持",
            _ => "无法完成本地存储操作，请检查数据库、日志、Blob 目录和访问权限",
        },
    )
}
