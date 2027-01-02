//! Local history maintenance never starts or connects to a daemon.
use super::{Result, failure, line, positive};
use flint_daemon::storage::{BlobPruneReport, DEFAULT_BLOB_GRACE_PERIOD, History, HistoryError};
#[cfg(unix)]
use flint_daemon::unix_fs;
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Component, Path},
    time::Duration,
};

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

pub(super) fn run(options: Options, root: Option<&Path>, out: &mut dyn Write) -> Result<()> {
    let root = root
        .filter(|root| !root.components().any(|c| c == Component::ParentDir))
        .ok_or_else(|| failure(1, "无法定位本地历史目录"))?;
    let blobs = root.join("blobs");
    #[cfg(windows)]
    let _guard = flint_daemon::lock_directories(&blobs)
        .map_err(|_| failure(1, "无法验证本地历史目录，请检查路径与权限"))?;
    #[cfg(unix)]
    let guard =
        unix_fs::pin(&blobs).map_err(|_| failure(1, "无法验证本地历史目录，请检查路径与权限"))?;

    let reader = || History::report_reader(root).map_err(storage_error);
    match options {
        Options::Check { json } => check(&reader()?, json, out),
        Options::Gc {
            apply: false,
            grace,
            json,
        } => {
            let report = reader()?
                .prune_orphan_blobs_with_grace(true, grace)
                .map_err(storage_error)?;
            gc(report, true, grace, json, out)
        }
        Options::Gc {
            apply: true,
            grace,
            json,
        } => {
            #[cfg(unix)]
            let unlink = |path: &Path, meta: &fs::Metadata| unlink_blob(&guard, path, meta);
            #[cfg(windows)]
            let unlink = |path: &Path, _: &fs::Metadata| fs::remove_file(path);
            let (report, checkpoint) =
                History::apply_blob_gc(root, grace, unlink).map_err(storage_error)?;
            gc(report, checkpoint.is_ok(), grace, json, out)
        }
    }
}

// Use the pinned directory even if an ancestor is renamed during the scan.
#[cfg(unix)]
fn unlink_blob(dir: &fs::File, path: &Path, expected: &fs::Metadata) -> std::io::Result<()> {
    use std::{io, os::unix::fs::MetadataExt};
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let actual = unix_fs::open_file(dir, name, false)?.metadata()?;
    if (actual.dev(), actual.ino(), actual.modified()?)
        != (expected.dev(), expected.ino(), expected.modified()?)
    {
        return Err(io::Error::other("Blob changed during GC"));
    }
    unix_fs::remove(dir, name)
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
    report: BlobPruneReport,
    ok: bool,
    grace: Duration,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    // A busy checkpoint does not undo successful unlinks.
    let checkpoint = if report.dry_run {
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
    } else if !report.dry_run {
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
            _ if error.is_busy() => "本地存储正被占用，请等待写入完成或停止后台服务后重试",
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
