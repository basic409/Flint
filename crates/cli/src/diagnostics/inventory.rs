//! Read-only doctor checks. Never print a path, a manifest field, a profile
//! name, an argument, or an error from the filesystem or daemon.
use super::{Check, CheckState};
use flint_daemon::plugins::diagnostics::cli_engine_counts;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn check(name: &'static str, detail: String, warning: bool, fix: &'static str) -> Check {
    Check {
        name,
        state: if warning {
            CheckState::Warn
        } else {
            CheckState::Ok
        },
        detail,
        suggestion: warning.then_some(fix),
    }
}

pub(super) fn plugins(store: Option<&Path>, cwd: Option<&Path>) -> (Check, Value) {
    // Use the same shadowing and legacy hook rules as "plugins list". If
    // scanning the workspace fails, still report what we can see globally.
    let inventory = |root| flint_daemon::plugins::inventory(store?, root).ok();
    #[cfg(windows)]
    let cwd_guard = cwd.and_then(directory_guard);
    #[cfg(windows)]
    let cwd = cwd.filter(|_| cwd_guard.is_some());
    let (items, partial) = match cwd.and_then(|root| inventory(Some(root))) {
        Some(items) => (items, false),
        None => match inventory(None) {
            Some(items) => (items, true),
            None => {
                return (
                    check(
                        "plugins",
                        "无法读取插件清单".into(),
                        true,
                        "检查私有目录、插件目录和 config.json 的格式及权限",
                    ),
                    Value::Null,
                );
            }
        },
    };
    let count = items.plugins.len();
    let diagnostics = items.diagnostics.len();
    let mut global = 0_usize;
    let mut workspace = 0_usize;
    // The scanner canonicalizes both roots. Only report fixed path patterns
    // and counts by scope, even when the directory itself contains a secret.
    let store = store.and_then(|root| fs::canonicalize(root).ok());
    for issue in &items.diagnostics {
        if issue.path.file_name().is_some_and(|s| s == "plugin.json")
            && issue
                .path
                .ancestors()
                .nth(2)
                .and_then(Path::file_name)
                .is_some_and(|s| s == "plugins")
        {
            if store
                .as_ref()
                .is_some_and(|root| issue.path.starts_with(root))
            {
                global += 1;
            } else {
                workspace += 1;
            }
        }
    }
    let invalid = global + workspace;
    let mut detail =
        format!("发现 {count} 个插件，{diagnostics} 个问题，缺失或损坏的清单 {invalid} 个");
    if partial {
        detail.push_str("（仅全局，当前目录无法检查）");
    }
    let mut paths = Vec::new();
    for (path, n) in [
        ("<store>/plugins/<redacted>/plugin.json", global),
        (".flint/plugins/<redacted>/plugin.json", workspace),
    ] {
        if n > 0 {
            paths.push(json!({ "path": path, "count": n }));
            detail.push_str(&format!("，{path} × {n}"));
        }
    }
    (
        check(
            "plugins",
            detail,
            partial || diagnostics > 0,
            "运行 flint plugins list 检查插件目录和清单",
        ),
        json!({
            "count": count,
            "diagnostics": diagnostics,
            "invalid_manifests": invalid,
            "paths": paths,
            "global_only": partial,
        }),
    )
}

pub(super) fn engines(store: Option<&Path>) -> (Check, Value) {
    let Some((count, available)) = store.and_then(|root| cli_engine_counts(root, executable))
    else {
        return (
            check(
                "cli_engines",
                "无法读取本地 CLI 引擎配置".into(),
                true,
                "检查本地历史库，确认与 CLI 版本一致的 Flint 后台服务正在运行",
            ),
            Value::Null,
        );
    };
    let unavailable = count - available;
    (
        check(
            "cli_engines",
            format!(
                "已配置 {count} 个本地 CLI 引擎，路径可用 {available} 个，不可用 {unavailable} 个"
            ),
            unavailable > 0,
            "在 Flint 设置中检查 CLI 引擎的绝对路径和执行权限",
        ),
        json!({ "count": count, "available": available, "unavailable": unavailable }),
    )
}

#[cfg(windows)]
pub(super) fn directory_guard(path: &Path) -> Option<Vec<fs::File>> {
    if !flint_daemon::plugins::diagnostics::local_volume(path) {
        return None;
    }
    flint_daemon::lock_directories(path).ok()
}

#[cfg(windows)]
pub(super) fn executable(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        && executable_image(path)
}

#[cfg(windows)]
pub(super) fn executable_image(path: &Path) -> bool {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    if path
        .file_name()
        .is_none_or(|s| s.as_encoded_bytes().contains(&b':'))
    {
        return false;
    }
    let Some(_guard) = path.parent().and_then(directory_guard) else {
        return false;
    };
    // Ask for execute access without launching the program or following a
    // replaced link. The host also needs to be able to read the image.
    const FILE_EXECUTE: u32 = 0x20;
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    fs::File::options()
        .access_mode(GENERIC_READ | FILE_EXECUTE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .and_then(|file| file.metadata())
        .is_ok_and(|m| {
            m.is_file() && m.len() > 0 && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        })
}

#[cfg(unix)]
pub(super) fn executable(path: &Path) -> bool {
    use flint_daemon::unix_fs;
    use std::os::unix::fs::PermissionsExt;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    unix_fs::pin(parent)
        .and_then(|dir| unix_fs::open_file(&dir, name, false))
        .and_then(|file| file.metadata())
        .is_ok_and(|m| m.len() > 0 && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn reject_nonlocal_paths_before_opening_any_files() {
        for path in [
            r"\\host\share\git.exe",
            r"\\?\UNC\host\share\git.exe",
            r"\\.\pipe\engine.exe",
            r"C:engine.exe",
            r"C:\tools\..\engine.exe",
        ] {
            assert!(!flint_daemon::plugins::diagnostics::local_volume(
                Path::new(path)
            ));
        }
    }

    #[test]
    fn git_check_only_inspects_local_files() -> std::io::Result<()> {
        use super::super::git_check;
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().canonicalize()?.join("private-search-dir");
        fs::create_dir(&dir)?;
        let program = dir.join(format!("git{}", std::env::consts::EXE_SUFFIX));
        let probe = || git_check(Some(dir.as_os_str()));
        assert_eq!(probe().state.as_str(), "warn");
        // A successful check must not require executing this file.
        fs::write(&program, b"fixture")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
        }
        let found = probe();
        assert_eq!(found.state.as_str(), "ok");
        assert!(!found.json().to_string().contains("private-search-dir"));
        assert_eq!(fs::read(program)?, b"fixture");
        Ok(())
    }

    #[test]
    fn plugin_paths_group_by_scope_and_respect_workspace_shadowing() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let store = root.join("store");
        let cwd = root.join("project");
        let global = store.join("plugins/hidden");
        let local = cwd.join(".flint/plugins/hidden");
        fs::create_dir_all(&global)?;
        fs::create_dir_all(&local)?;
        fs::write(local.join("plugin.json"), r#"{"disabled":"invalid"}"#)?;
        let (check, value) = plugins(Some(&store), Some(&cwd));
        assert_eq!(value["invalid_manifests"], 1);
        assert_eq!(
            value["paths"],
            json!([{"path":".flint/plugins/<redacted>/plugin.json", "count":1}])
        );
        assert!(!check.detail.contains("hidden"));
        assert_eq!(check.state.as_str(), "warn");
        let checks = [check];
        assert_eq!(
            super::super::conclusion(&checks, false).0,
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(
            super::super::conclusion(&checks, true).0,
            std::process::ExitCode::FAILURE
        );
        Ok(())
    }

    #[test]
    fn unavailable_engine_paths_are_not_executable() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = fs::canonicalize(tmp.path())?;
        let program = dir.join("missing.exe");
        assert!(!executable(Path::new("relative.exe")));
        assert!(!executable(&program));
        fs::write(&program, [])?;
        assert!(!executable(&program));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(&program, b"fixture")?;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o600))?;
            assert!(!executable(&program));
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
            assert!(executable(&program));
        }
        Ok(())
    }
}
