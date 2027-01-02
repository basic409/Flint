//! Offline health checks and aggregate reports over the local history store.
use super::{
    LocalHistoryClient, LocalHistoryEndpoint, MISSING, OFFLINE, Result, display, failure, line,
};
use flint_daemon::LocalReport;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod inventory;

const EXPECTED_SCHEMA_VERSION: u32 = 11;
const DAY_MS: u64 = 86_400_000;
const KEYRING_BACKEND: &str = if cfg!(windows) {
    "dpapi"
} else if cfg!(target_os = "macos") {
    "keychain"
} else if cfg!(target_os = "linux") {
    "secret-service"
} else {
    "unsupported"
};

pub(super) fn parse_stats(args: &[&str]) -> Option<(Option<u32>, bool)> {
    let mut days = None;
    let mut json = false;
    let mut rest = args.iter().copied();
    while let Some(flag) = rest.next() {
        match flag {
            "--days" if days.is_none() => days = Some(super::positive(rest.next()?)?),
            "--json" if !json => json = true,
            _ => return None,
        }
    }
    Some((days, json))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckState {
    Ok,
    Warn,
    Error,
}

impl CheckState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

struct Check {
    name: &'static str,
    state: CheckState,
    detail: String,
    suggestion: Option<&'static str>,
}

impl Check {
    fn repair_command(&self) -> Option<&'static str> {
        // Only offer a command where the remedy is unambiguous. Replacing
        // a running service or repairing a database requires user judgment.
        match (self.name, self.state) {
            ("daemon", CheckState::Error) => Some("flint-daemon desktop-serve"),
            #[cfg(unix)]
            ("storage", CheckState::Warn) => Some("chmod 700 ~/.flint"),
            _ => None,
        }
    }

    fn json(&self) -> Value {
        json!({
            "name": self.name,
            "status": self.state.as_str(),
            "detail": self.detail,
            "suggestion": self.suggestion,
            "repair_command": self.repair_command(),
        })
    }
}

fn error(name: &'static str, detail: &'static str, suggestion: &'static str) -> Check {
    Check {
        name,
        state: CheckState::Error,
        detail: detail.into(),
        suggestion: Some(suggestion),
    }
}

#[cfg(windows)]
fn writable(dir: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    // Ask Windows for FILE_ADD_FILE on the directory itself. Its read-only
    // attribute does not describe the effective ACL. No probe file is created.
    fs::OpenOptions::new()
        .access_mode(0x0002)
        .custom_flags(0x0200_0000)
        .open(dir)
        .is_ok()
}

#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(dir).is_ok_and(|m| m.permissions().mode() & 0o700 == 0o700)
}

fn store_check(root: Option<&Path>) -> Check {
    let Some((root, meta)) = root.and_then(|path| Some((path, fs::symlink_metadata(path).ok()?)))
    else {
        return error(
            "storage",
            "本地私有存储目录不可用",
            "确认目录存在且当前用户有访问权限",
        );
    };
    if !meta.is_dir() || fs::read_dir(root).is_err() {
        return error(
            "storage",
            "本地私有存储目录不可读",
            "检查目录类型和读取权限",
        );
    }
    if !writable(root) {
        return error(
            "storage",
            "本地私有存储目录为只读",
            "检查当前用户对目录的写权限",
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Check {
                name: "storage",
                state: CheckState::Warn,
                detail: "本地私有存储目录权限偏宽".into(),
                suggestion: Some("收紧目录权限，使其只允许当前用户访问"),
            };
        }
    }
    Check {
        name: "storage",
        state: CheckState::Ok,
        detail: "本地私有存储目录具有读写权限".into(),
        suggestion: None,
    }
}

fn sqlite_check(version: Option<u32>) -> Check {
    let Some(version) = version else {
        return error(
            "sqlite",
            "无法只读打开 SQLite 历史库",
            "备份后检查数据库、日志和内容目录是否完整",
        );
    };
    let outdated = version < EXPECTED_SCHEMA_VERSION;
    Check {
        name: "sqlite",
        state: if outdated {
            CheckState::Warn
        } else {
            CheckState::Ok
        },
        detail: format!("SQLite 历史库可打开，表结构版本 {version}"),
        suggestion: outdated.then_some("让 Flint 完成历史库迁移后再次运行体检"),
    }
}

fn daemon_check(version: Option<&str>) -> Check {
    let Some(version) = version else {
        return error(
            "daemon",
            "无法连接 flint-daemon",
            "启动 Flint 桌面端或运行 flint-daemon desktop-serve",
        );
    };
    let found = version == env!("CARGO_PKG_VERSION");
    Check {
        name: "daemon",
        state: if found {
            CheckState::Ok
        } else {
            CheckState::Warn
        },
        detail: if found {
            format!("flint-daemon {version} 已连接")
        } else {
            "服务已连接，版本与 CLI 不一致".into()
        },
        suggestion: (!found).then_some("重新启动与当前 CLI 匹配的 flint-daemon"),
    }
}

// Never echo arbitrary text supplied by a different daemon build.
fn numeric_version(version: &str) -> bool {
    version.split('.').count() == 3
        && version.split('.').all(|part| {
            part.parse::<u32>()
                .is_ok_and(|number| number.to_string() == part)
        })
}

#[cfg(windows)]
fn keyring_probe() -> Option<Command> {
    let root = std::env::var_os("SystemRoot")?;
    let system = Path::new(&root).join("System32");
    let mut cmd = Command::new(system.join("WindowsPowerShell/v1.0/powershell.exe"));
    // The daemon uses current-user DPAPI. Protect an empty buffer in memory,
    // without opening, enumerating or persisting any credential.
    cmd.env_clear()
        .env("SystemRoot", &root)
        .env("WINDIR", &root)
        .current_dir(system)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            concat!(
                "$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName System.Security; ",
                "$null = [Security.Cryptography.ProtectedData]::Protect(",
                "[byte[]]::new(0), $null, [Security.Cryptography.DataProtectionScope]::CurrentUser)"
            ),
        ]);
    Some(cmd)
}

// Use only the system tools, independent of the working directory and PATH.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn system_tool(name: &str) -> std::path::PathBuf {
    Path::new("/").join("usr/bin").join(name)
}

#[cfg(target_os = "macos")]
fn keyring_probe() -> Option<Command> {
    let mut cmd = Command::new(system_tool("security"));
    cmd.env_clear()
        .current_dir("/")
        .args(["default-keychain", "-d", "user"]);
    Some(cmd)
}

#[cfg(target_os = "linux")]
fn keyring_probe() -> Option<Command> {
    use std::os::unix::fs::PermissionsExt;
    let tool = fs::metadata(system_tool("secret-tool")).ok()?;
    if !tool.is_file() || tool.permissions().mode() & 0o111 == 0 {
        return None;
    }
    let mut cmd = Command::new(system_tool("gdbus"));
    cmd.env_clear().current_dir("/");
    for name in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "HOME"] {
        if let Some(value) = std::env::var_os(name) {
            // The offline probe must not follow a remote bus address.
            if name == "DBUS_SESSION_BUS_ADDRESS"
                && !value
                    .to_str()
                    .is_some_and(|s| s.starts_with("unix:") && !s.contains(';'))
            {
                return None;
            }
            cmd.env(name, value);
        }
    }
    cmd.args([
        "call",
        "--session",
        "--dest",
        "org.freedesktop.secrets",
        "--object-path",
        "/org/freedesktop/secrets",
        "--method",
        "org.freedesktop.DBus.Peer.Ping",
        "--timeout",
        "2",
    ]);
    Some(cmd)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn keyring_probe() -> Option<Command> {
    None
}

fn keyring_available() -> bool {
    keyring_probe().is_some_and(|mut probe| {
        let Ok(mut child) = probe
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let end = Instant::now() + Duration::from_secs(4);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    })
}

fn keyring_check(available: bool) -> Check {
    if !available {
        return Check {
            name: "keyring",
            state: CheckState::Warn,
            detail: "无法确认系统密钥库可用".into(),
            suggestion: Some("在当前用户的桌面会话中启用系统密钥库并重新运行 flint doctor"),
        };
    }
    Check {
        name: "keyring",
        state: CheckState::Ok,
        detail: "系统密钥库接口可用，未读取任何条目".into(),
        suggestion: None,
    }
}

fn git_check() -> Check {
    // Inherited Git trace settings can write to files even for --version.
    let mut git = Command::new("git");
    git.env_clear();
    for name in ["PATH", "SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            git.env(name, value);
        }
    }
    let output = git
        .arg("--version")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    if let Ok(result) = output
        && result.status.success()
        && let Ok(text) = std::str::from_utf8(&result.stdout)
        && let Some(version) = text.trim().strip_prefix("git version ")
        && let Some(version) = version.split_whitespace().next()
        && let Some((major, minor)) = version.split_once('.')
        && let Ok(major) = major.parse::<u32>()
        && let Some(minor) = minor.split('.').next()
        && let Ok(minor) = minor.parse::<u32>()
    {
        return Check {
            name: "git",
            state: CheckState::Ok,
            detail: format!("Git {major}.{minor} 可用"),
            suggestion: None,
        };
    }
    Check {
        name: "git",
        state: CheckState::Warn,
        detail: "无法确认 Git 版本".into(),
        suggestion: Some("安装 Git 并在终端运行 git --version 验证"),
    }
}

fn catalog_check(report: Option<&LocalReport>) -> (Check, Value) {
    let counts = report.and_then(|r| r.catalog_counts().ok());
    let complete = matches!(counts, Some((1.., 1.., _)));
    let catalog = json!({
        "providers": {"count": counts.map(|c| c.0)},
        "models": {"count": counts.map(|c| c.1)},
        "mcp": {"count": counts.map(|c| c.2)}
    });
    let check = Check {
        name: "catalog",
        state: if complete {
            CheckState::Ok
        } else {
            CheckState::Warn
        },
        detail: match counts {
            Some((p, m, servers)) => {
                format!("已配置 {p} 个厂商、{m} 个模型、{servers} 个 MCP 服务")
            }
            None => "无法读取厂商、模型和 MCP 配置计数".into(),
        },
        suggestion: if counts.is_none() {
            Some("检查本地配置和历史库")
        } else if !complete {
            Some("在 Flint 设置中配置至少一个可用厂商和模型")
        } else {
            None
        },
    };
    (check, catalog)
}

// Keep the observed severity independent of the caller's exit policy.
fn conclusion(checks: &[Check], strict: bool) -> (ExitCode, &'static str) {
    if checks
        .iter()
        .any(|c| c.name == "daemon" && c.state == CheckState::Error)
    {
        return (ExitCode::from(OFFLINE), "需要处理");
    }
    let warnings = checks.iter().any(|c| c.state == CheckState::Warn);
    if checks.iter().any(|c| c.state == CheckState::Error) || (strict && warnings) {
        (ExitCode::FAILURE, "需要处理")
    } else if warnings {
        (ExitCode::SUCCESS, "通过（有警告）")
    } else {
        (ExitCode::SUCCESS, "正常")
    }
}

pub(super) fn doctor(
    endpoint: Option<&LocalHistoryEndpoint>,
    json_output: bool,
    strict: bool,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let store = endpoint.and_then(LocalHistoryEndpoint::store_directory);
    let storage = store_check(store);
    let report = endpoint.and_then(|endpoint| LocalReport::open(endpoint).ok());
    let version = report.as_ref().map(LocalReport::schema_version);
    let sqlite = sqlite_check(version);
    let (catalog, catalog_value) = catalog_check(report.as_ref());
    drop(report);
    let mut client = endpoint.and_then(|endpoint| LocalHistoryClient::connect(endpoint).ok());
    let daemon_version = client
        .as_mut()
        .and_then(|client| client.report_version().ok());
    let daemon = daemon_check(daemon_version.as_deref());
    let (engines, engine_value) =
        inventory::engines(client.as_mut().filter(|_| daemon.state == CheckState::Ok));
    drop(client);
    let (plugins, plugin_value) =
        inventory::plugins(store, std::env::current_dir().ok().as_deref());
    let keyring = keyring_check(keyring_available());
    let git = git_check();
    let checks = [
        storage, sqlite, daemon, keyring, git, catalog, plugins, engines,
    ];
    let (code, summary) = conclusion(&checks, strict);
    if json_output {
        line(
            out,
            &json!({
                "ok": code == ExitCode::SUCCESS,
                "strict": strict,
                "cli_version": env!("CARGO_PKG_VERSION"),
                "daemon_connected": daemon_version.is_some(),
                "daemon_version": daemon_version.as_deref().filter(|v| numeric_version(v)),
                "keyring_backend": KEYRING_BACKEND,
                "checks": checks.iter().map(Check::json).collect::<Vec<_>>(),
                "catalog": catalog_value,
                "plugins": plugin_value,
                "cli_engines": engine_value,
                "schema_version": version,
            }),
        )?;
    } else {
        writeln!(out, "flint {}", env!("CARGO_PKG_VERSION"))?;
        for check in &checks {
            writeln!(
                out,
                "[{}] {}：{}",
                check.state.as_str(),
                check.name,
                check.detail
            )?;
            if let Some(suggestion) = check.suggestion {
                writeln!(out, "  建议：{suggestion}")?;
            }
        }
        writeln!(out, "体检结果：{summary}")?;
        out.flush()?;
    }
    Ok(code)
}

pub(super) fn stats(
    endpoint: &LocalHistoryEndpoint,
    days: Option<u32>,
    json_output: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
    let window = days.map(|n| now.saturating_sub(u64::from(n).saturating_mul(DAY_MS))..=now);
    let report = LocalReport::open(endpoint).map_err(|_| {
        if endpoint
            .store_directory()
            .is_some_and(|dir| matches!(dir.join("history.sqlite3").try_exists(), Ok(false)))
        {
            return failure(MISSING, "本地历史库不存在，请启动 Flint 桌面端");
        }
        failure(1, "无法只读打开本地历史库，请运行 flint doctor")
    })?;
    let (data, mut charges) = report
        .usage(window)
        .map_err(|_| "无法读取完整的用量记录，请检查历史库和时间范围")?;
    let totals = data.totals;
    let tokens = json!({
        "input": totals.input_tokens, "output": totals.output_tokens,
        "reasoning": totals.reasoning_tokens, "cache_read": totals.cache_read_tokens,
        "cache_write": totals.cache_write_tokens, "uncached": totals.uncached_tokens,
        "context_used": totals.context_used,
    });
    let mut known = Vec::new();
    display::redact_charges(&mut charges);
    for charge in charges.subtotals {
        known.push(json!({"currency": charge.currency, "amount": charge.amount,
            "requests": charge.request_count.0, "confidence": charge.confidence}));
    }
    let unknown = charges.unknown_requests.0;
    if json_output {
        line(
            out,
            &json!({
                "ok": true, "days": days, "sessions": data.session_count, "messages": data.message_count,
                "requests": totals.request_count, "tokens": tokens,
                "costs": {"known": known, "unknown_pricing_requests": unknown},
            }),
        )?;
    } else {
        writeln!(
            out,
            "统计范围：{}",
            days.map_or("全部".into(), |n| format!("最近 {n} 天"))
        )?;
        writeln!(out, "会话数：{}", data.session_count)?;
        writeln!(out, "消息数：{}", data.message_count)?;
        writeln!(out, "请求数：{}", totals.request_count)?;
        let show = |v: Option<u64>| v.map_or_else(|| "未知".to_owned(), |n| n.to_string());
        writeln!(
            out,
            "Token 输入 {}，输出 {}，推理 {}，缓存读取 {}，缓存写入 {}，未缓存 {}，上下文 {}",
            show(totals.input_tokens),
            show(totals.output_tokens),
            show(totals.reasoning_tokens),
            show(totals.cache_read_tokens),
            show(totals.cache_write_tokens),
            show(totals.uncached_tokens),
            show(totals.context_used)
        )?;
        for cost in known {
            let source = if cost["confidence"] == "Estimated" {
                "估算"
            } else {
                "上报"
            };
            writeln!(
                out,
                "{source}费用：{} {}（{} 次请求）",
                cost["amount"].as_str().unwrap_or_default(),
                cost["currency"].as_str().unwrap_or_default(),
                cost["requests"]
            )?;
        }
        writeln!(out, "未定价请求数：{unknown}")?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthy_checks_pass_both_policies() {
        let checks = [
            sqlite_check(Some(EXPECTED_SCHEMA_VERSION)),
            daemon_check(Some(env!("CARGO_PKG_VERSION"))),
            keyring_check(true),
        ];
        assert!(checks.iter().all(|c| c.json()["status"] == "ok"));
        for strict in [false, true] {
            assert_eq!(conclusion(&checks, strict), (ExitCode::SUCCESS, "正常"));
        }
    }

    #[test]
    fn unconfirmed_keyring_is_a_warning_even_in_strict_mode() {
        let checks = [keyring_check(false)];
        assert_eq!(
            conclusion(&checks, false),
            (ExitCode::SUCCESS, "通过（有警告）")
        );
        assert_eq!(conclusion(&checks, true).0, ExitCode::FAILURE);
        let value = checks[0].json();
        assert_eq!(value["status"], "warn");
        assert_eq!(value["detail"], "无法确认系统密钥库可用");
        assert!(value["suggestion"].is_string());
    }

    #[test]
    fn unreadable_sqlite_fails_even_with_a_connected_daemon() {
        let checks = [
            daemon_check(Some(env!("CARGO_PKG_VERSION"))),
            sqlite_check(None),
            keyring_check(false),
        ];
        assert_eq!(checks[1].json()["status"], "error");
        for strict in [false, true] {
            assert_eq!(conclusion(&checks, strict).0, ExitCode::FAILURE);
        }
    }

    #[test]
    fn disconnection_takes_precedence_over_other_errors() {
        let checks = [sqlite_check(None), daemon_check(None), keyring_check(false)];
        for strict in [false, true] {
            assert_eq!(conclusion(&checks, strict).0, ExitCode::from(3));
        }
    }
}
