use super::{ExecutionWorker, History, Result, rejected, unavailable};
use crate::worktree::{read_text, text_length};
use flint_core::{NativeToolCancellationToken, NativeToolContext, NativeTools};
use flint_protocol::{
    AgentMode, DesktopReply, PluginDiagnostic, PluginInfo, PluginScope, Workspace,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) fn canonical(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() || !local(path) {
        return Err(rejected("请选择本地项目的绝对路径"));
    }
    let (root, _guards) = flint_core::workspace_index::guarded_root(path)
        .map_err(|_| rejected("项目目录不可用，请检查路径与访问权限"))?;
    if !local(&root) || !root.is_dir() || root.file_name().is_none() {
        return Err(rejected("请选择本地项目文件夹"));
    }
    Ok(root)
}

#[cfg(windows)]
pub(super) fn local(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

#[cfg(not(windows))]
pub(super) fn local(_: &Path) -> bool {
    true
}

pub(super) fn add(db: &History, path: &str) -> Result<Workspace> {
    let root = canonical(Path::new(path))?;
    let name = root
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| rejected("无效项目名称"))?;
    let path = dunce::simplified(&root)
        .to_str()
        .filter(|s| s.len() <= 8192)
        .ok_or_else(|| rejected("项目路径过长或无效"))?;
    let workspaces = db.workspaces().map_err(unavailable)?;
    if db
        .desktop_settings()
        .map_err(unavailable)?
        .cli_engines
        .iter()
        .any(|p| {
            Path::new(&p.program)
                .parent()
                .is_some_and(|dir| crate::worktree::overlaps(dir, &root))
        })
    {
        return Err(rejected("项目与本地 CLI 程序目录不能重叠"));
    }
    for workspace in &workspaces {
        if let Some((directory, _)) = db.cli(workspace.workspace_id).map_err(unavailable)? {
            let directory = Path::new(&directory);
            if directory.starts_with(&root) || root.starts_with(directory) {
                return Err(rejected("项目与受信 CLI 目录不能重叠"));
            }
        }
        if let Some((directory, _)) = db.verifiers(workspace.workspace_id).map_err(unavailable)? {
            let directory = Path::new(&directory);
            if directory.starts_with(&root) || root.starts_with(directory) {
                return Err(rejected("项目与受信验证程序目录不能重叠"));
            }
        }
    }
    if workspaces.len() >= 128 && !workspaces.iter().any(|w| w.root_path == path) {
        return Err(rejected("最多可添加 128 个项目"));
    }
    db.add_workspace(name, path).map_err(unavailable)
}

pub(super) fn rename(db: &History, id: u32, alias: Option<&str>) -> Result<()> {
    db.rename_workspace(id, alias).map_err(|error| match error {
        flint_storage::HistoryError::Invalid("invalid workspace alias") => {
            rejected("工作区别名最多 64 个字符，不能包含控制字符")
        }
        flint_storage::HistoryError::Invalid(_) => rejected("工作区不存在"),
        other => unavailable(other),
    })
}

pub(super) fn root(db: &History, id: u32) -> Result<PathBuf> {
    let project = db
        .workspace(id)
        .map_err(unavailable)?
        .ok_or_else(|| rejected("项目不存在"))?;
    let path = Path::new(&project.root_path);
    let root = canonical(path)?;
    if dunce::simplified(&root) != path {
        return Err(rejected("项目路径已更改，请重新选择项目"));
    }
    Ok(root)
}

impl ExecutionWorker {
    /// Inspect the selected project, or only global plugins when no project is open.
    pub fn plugin_inventory(
        &self,
        project: Option<&Path>,
    ) -> crate::Result<flint_core::plugins::Inventory> {
        Ok(flint_core::plugins::inventory(&self.store, project)?)
    }

    /// Save a private choice for this directory ID. None restores the bundle default.
    pub fn set_plugin_enabled(&self, dir_name: &str, enabled: Option<bool>) -> crate::Result<()> {
        Ok(flint_core::plugins::set_enabled(
            &self.store,
            dir_name,
            enabled,
        )?)
    }
}

pub(super) fn list_plugins(owner: &ExecutionWorker, id: Option<u32>) -> Result<DesktopReply> {
    let project = id.map(|id| root(&owner.history, id)).transpose()?;
    let inventory = owner
        .plugin_inventory(project.as_deref())
        .map_err(|_| rejected("无法读取插件，请检查插件目录和个人配置"))?;
    let plugins = inventory
        .plugins
        .into_iter()
        .map(|plugin| PluginInfo {
            name: plugin
                .manifest
                .map_or_else(|| plugin.dir_name.clone(), |manifest| manifest.name),
            dir_name: plugin.dir_name,
            scope: match plugin.scope {
                flint_core::plugins::Scope::Workspace => PluginScope::Workspace,
                flint_core::plugins::Scope::Global => PluginScope::Global,
            },
            shadows_global: plugin.shadows_global,
            enabled: plugin.enabled,
            enabled_override: plugin.enabled_override,
            hooks: u8::from(plugin.has_hooks),
            skills: plugin.skills.len() as u32,
            rules: plugin.rules.len() as u32,
            mcp: u8::from(plugin.has_mcp_config),
        })
        .collect();
    let diagnostics = inventory
        .diagnostics
        .into_iter()
        .map(|issue| {
            // As in the CLI, distinguish .flint/plugins from plugins without exposing host roots.
            let path = issue
                .path
                .strip_prefix(&owner.store)
                .ok()
                .or_else(|| {
                    project
                        .as_ref()
                        .and_then(|p| issue.path.strip_prefix(p).ok())
                })
                .unwrap_or(Path::new("plugins"));
            // An invalid directory name can itself contain arbitrary text.
            let path = if issue.reason == "invalid plugin directory name" {
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(path)
            } else {
                path
            };
            PluginDiagnostic {
                path: super::redact(&path.to_string_lossy().replace('\\', "/"), &[]),
                reason: plugin_diagnostic_reason(&issue.reason),
            }
        })
        .collect();
    Ok(DesktopReply::Plugins {
        plugins,
        diagnostics,
    })
}

// Never forward raw parser or OS errors. Only numeric JSON locations and
// known, actionable messages may cross the desktop boundary.
fn plugin_diagnostic_reason(reason: &str) -> String {
    let shadowed = reason.strip_suffix(" (global copy remains shadowed)");
    let reason = shadowed.unwrap_or(reason);
    let mut message = if let Some((line, column)) = reason
        .strip_prefix("invalid JSON at line ")
        .and_then(|s| s.split_once(", column "))
        && let (Ok(line), Ok(column)) = (line.parse::<usize>(), column.parse::<usize>())
    {
        format!("JSON 格式错误，请检查第 {line} 行、第 {column} 列。")
    } else {
        match reason {
            "missing plugin.json" => "缺少 plugin.json，请补充插件清单。",
            "expected a JSON object" => "插件清单的顶层必须是 JSON 对象。",
            "disabled must be a boolean" => "disabled 必须是布尔值 true 或 false。",
            "invalid plugin directory name" => {
                "目录名只能包含 1–64 个英文字母、数字、短横线或下划线。"
            }
            "file exceeds 64 KiB" => "文件超过 64 KiB，请精简内容。",
            "directory name does not match installed spelling" => "请检查插件目录名的大小写。",
            "plugin directory exceeds 128 entries" => "目录中最多可有 128 个条目。",
            "Markdown scan limit reached" => "已达到 Markdown 文件扫描上限。",
            s if s.starts_with("name must be a nonempty") => {
                "name 不能为空，也不能包含路径分隔符、冒号或控制字符。"
            }
            s if s.ends_with("must be a string without NUL") => {
                "清单中的文本字段必须是不含空字符的字符串。"
            }
            _ => "无法安全读取，请检查文件类型、路径和访问权限。",
        }
        .to_owned()
    };
    if shadowed.is_some() {
        message.push_str("同名全局插件仍被工作区覆盖。");
    }
    message
}

pub(super) fn rules(owner: &ExecutionWorker, id: u32) -> Result<Vec<flint_core::PrefixEntry>> {
    let Some(workspace_id) = owner.history.chat_workspace(id).map_err(unavailable)? else {
        return Ok(Vec::new());
    };
    let root = root(&owner.history, workspace_id)?;
    let mut rules = load_rules(&root, &owner.store, id)?;
    rules.extend(plugin_context(&owner.history, &root, &owner.store));
    Ok(rules)
}

fn plugin_context(db: &History, root: &Path, store: &Path) -> Vec<flint_core::PrefixEntry> {
    let Ok(mut entries) = flint_core::plugins::instructions(store, root) else {
        eprintln!("Flint plugins: rejected bundle directory or private preferences");
        return Vec::new();
    };
    if !entries.is_empty() {
        // Drop whole documents if the outbound filter cannot verify them.
        let Ok(keys) = super::mcp::keys(db) else {
            return Vec::new();
        };
        entries.retain(|entry| {
            std::str::from_utf8(&entry.content).is_ok_and(|text| super::redact(text, &keys) == text)
        });
    }
    entries
}

fn load_rules(root: &Path, store: &Path, id: u32) -> Result<Vec<flint_core::PrefixEntry>> {
    let mut tools = None;
    let session = format!("chat-{id}");
    let mut rules = Vec::new();
    for name in [".flint/rules.md", "AGENTS.md"] {
        let path = root.join(name);
        let Some(bytes) =
            text_length(&path).map_err(|_| rejected(&format!("无法安全读取项目 {name}")))?
        else {
            continue;
        };
        if bytes > 64 * 1024 {
            return Err(rejected(&format!("项目 {name} 超过 64 KiB，请精简规则")));
        }
        let tools = match &mut tools {
            Some(tools) => tools,
            None => tools.insert(
                NativeTools::open(root, History::open(store).map_err(unavailable)?)
                    .map_err(|_| rejected("项目目录不可用"))?,
            ),
        };
        let ctx = NativeToolContext {
            session_id: &session,
            task_id: "rules",
            turn_id: "rules",
            call_id: name,
            mode: AgentMode::Ask,
            plan_approved: false,
            approved_plan_scope: &[],
            can_intercept_effects: true,
            approval_request_id: None,
            now_ms: crate::now_ms().map_err(unavailable)?,
            deadline: Instant::now() + Duration::from_secs(2),
            cancellation: NativeToolCancellationToken::default(),
        };
        let text = read_text(tools, &ctx, &path, bytes)
            .map_err(|_| rejected(&format!("无法安全读取项目 {name}，请检查文件和 UTF-8 编码")))?;
        if !text.trim().is_empty() {
            rules.push(flint_core::PrefixEntry::new(name, text));
        }
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn desktop_lists_selected_bundles_and_restores_manifest_defaults()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use super::super::Desktop;
        use flint_protocol::DesktopCommand::{ListPlugins, SetPluginEnabled};

        let temp = tempfile::tempdir()?;
        let store = temp.path().join("store");
        let project = temp.path().join("repo");
        let global = store.join("plugins/style");
        let local = project.join(".flint/plugins/style");
        let broken = project.join(".flint/plugins/broken");
        let mut desktop = Desktop::open(&store)?;
        fs::create_dir_all(&global)?;
        fs::create_dir_all(local.join("rules"))?;
        fs::create_dir_all(local.join("skills/check"))?;
        fs::create_dir_all(&broken)?;
        fs::write(global.join("plugin.json"), "{}")?;
        fs::write(
            broken.join("plugin.json"),
            r#"{"description":"private fixture","#,
        )?;
        fs::write(
            local.join("plugin.json"),
            r#"{"name":"Style","disabled":true}"#,
        )?;
        fs::write(local.join("hooks.json"), "{}")?;
        fs::write(local.join("mcp_config.json"), "{}")?;
        fs::write(local.join("rules/style.md"), "rule")?;
        fs::write(local.join("skills/check/SKILL.md"), "skill")?;
        let workspace = add(&desktop.owner.history, &project.to_string_lossy())
            .map_err(|_| "failed to register plugin workspace")?;
        let mut execute = |cmd| desktop.execute(cmd, || false);
        let Ok(DesktopReply::Plugins {
            plugins,
            diagnostics,
        }) = execute(ListPlugins { workspace_id: None })
        else {
            panic!("expected global inventory");
        };
        assert!(diagnostics.is_empty());
        assert_eq!(plugins.len(), 1);
        assert!(matches!(plugins[0].scope, PluginScope::Global));
        assert!(plugins[0].enabled);
        assert!(
            execute(ListPlugins {
                workspace_id: Some(u32::MAX)
            })
            .is_err()
        );
        let config = store.join("config.json");
        let before = fs::read(&config).ok();
        for dir_name in ["../style", r"..\style", "", "a/b", &"x".repeat(65)] {
            for enabled in [Some(true), None] {
                assert!(
                    execute(SetPluginEnabled {
                        dir_name: dir_name.into(),
                        enabled,
                    })
                    .is_err()
                );
            }
        }
        assert_eq!(fs::read(&config).ok(), before);

        for enabled in [Some(true), Some(false), None] {
            assert!(matches!(
                execute(SetPluginEnabled {
                    dir_name: "style".into(),
                    enabled
                }),
                Ok(DesktopReply::Accepted {})
            ));
            let Ok(DesktopReply::Plugins {
                plugins,
                diagnostics,
            }) = execute(ListPlugins {
                workspace_id: Some(workspace.workspace_id),
            })
            else {
                panic!("expected workspace inventory");
            };
            assert_eq!(plugins.len(), 1);
            let plugin = &plugins[0];
            assert_eq!(plugin.name, "Style");
            assert!(matches!(plugin.scope, PluginScope::Workspace));
            assert!(plugin.shadows_global);
            assert_eq!(plugin.enabled, enabled.unwrap_or(false));
            assert_eq!(plugin.enabled_override, enabled);
            assert_eq!(
                (plugin.hooks, plugin.skills, plugin.rules, plugin.mcp),
                (1, 1, 1, 1)
            );
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].path, ".flint/plugins/broken/plugin.json");
            assert!(
                diagnostics[0]
                    .reason
                    .starts_with("JSON 格式错误，请检查第 1 行、第 ")
            );
            assert!(!diagnostics[0].reason.contains("fixture"));
        }
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn plugin_diagnostics_keep_locations_but_never_echo_untrusted_text()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use super::super::Desktop;
        let temp = tempfile::tempdir()?;
        let store = temp.path().join("store");
        let project = temp.path().join("repo");
        let desktop = Desktop::open(&store)?;
        let global = store.join("plugins/style");
        let local = project.join(".flint/plugins/style");
        fs::create_dir_all(&global)?;
        fs::create_dir_all(&local)?;
        fs::create_dir_all(store.join("plugins/invalid fixture"))?;
        fs::write(global.join("plugin.json"), "{}")?;
        fs::write(
            local.join("plugin.json"),
            r#"{"disabled":"private fixture"}"#,
        )?;
        let workspace = add(&desktop.owner.history, &project.to_string_lossy())
            .map_err(|_| "failed to register plugin workspace")?;
        let Ok(DesktopReply::Plugins {
            plugins,
            diagnostics,
        }) = list_plugins(&desktop.owner, Some(workspace.workspace_id))
        else {
            panic!("expected plugin diagnostics");
        };
        assert!(plugins.is_empty());
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].path, "plugins");
        assert_eq!(diagnostics[1].path, ".flint/plugins/style/plugin.json");
        assert!(diagnostics[1].reason.contains("disabled"));
        assert!(diagnostics[1].reason.contains("同名全局插件仍被工作区覆盖"));
        for issue in &diagnostics {
            assert!(!issue.reason.contains("fixture"));
            assert!(
                !issue
                    .reason
                    .contains(temp.path().to_string_lossy().as_ref())
            );
        }
        let unexpected = format!("invalid JSON at line 3, column 2: {}", store.display());
        assert_eq!(
            plugin_diagnostic_reason(&unexpected),
            plugin_diagnostic_reason("unknown")
        );
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn worker_lists_and_resets_plugin_overrides() -> crate::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let root = base.join("repo");
        let dir = root.join(".flint/plugins/style");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("plugin.json"), r#"{"disabled":true}"#)?;
        crate::run_headless(&base.join("store"), |worker| {
            assert!(worker.plugin_inventory(None)?.plugins.is_empty());
            assert!(!worker.plugin_inventory(Some(&root))?.plugins[0].enabled);
            worker.set_plugin_enabled("style", Some(true))?;
            assert!(worker.plugin_inventory(Some(&root))?.plugins[0].enabled);
            worker.set_plugin_enabled("style", None)?;
            assert!(!worker.plugin_inventory(Some(&root))?.plugins[0].enabled);
            assert!(worker.set_plugin_enabled("../style", Some(true)).is_err());
            Ok(())
        })
    }

    #[test]
    fn plugin_context_is_filtered_and_tracks_private_switches() -> crate::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let root = base.join("repo");
        let store = base.join("store");
        let db = History::open(&store)?;
        let plugin = root.join(".flint/plugins/style");
        fs::create_dir_all(plugin.join("skills/format"))?;
        fs::create_dir_all(plugin.join("rules"))?;
        fs::write(plugin.join("plugin.json"), "{}")?;
        fs::write(plugin.join("skills/format/SKILL.md"), "Indent with spaces")?;
        fs::write(plugin.join("rules/style.md"), "Use UTF-8")?;
        fs::write(plugin.join("rules/omit.md"), concat!("api_", "key"))?;
        // Without the desktop schema the outbound filter cannot check keys.
        assert!(plugin_context(&db, &root, &store).is_empty());
        db.init_desktop()?;
        let entries = plugin_context(&db, &root, &store);
        assert_eq!(
            entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
            [
                "plugins/style/rules/style.md",
                "plugins/style/skills/format/SKILL.md"
            ]
        );
        flint_core::plugins::set_enabled(&store, "style", false)?;
        assert!(plugin_context(&db, &root, &store).is_empty());
        Ok(())
    }
    #[test]
    fn optional_layers_are_independent_ordered_and_guarded() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("repo");
        let store = temp.path().join("store");
        fs::create_dir_all(root.join(".flint"))?;
        let root = fs::canonicalize(root)?;
        let extra = root.join(".flint/rules.md");
        let load = || load_rules(&root, &store, 1);
        assert!(load().expect("empty").is_empty());
        fs::write(&extra, "补充")?;
        assert_eq!(load().expect("optional only")[0].content, "补充".as_bytes());
        fs::write(root.join("AGENTS.md"), "根")?;
        let both = load().expect("both");
        assert_eq!(
            both.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
            [".flint/rules.md", "AGENTS.md"]
        );
        assert_eq!(both, load().expect("stable"));
        fs::hard_link(&extra, root.join("other"))?;
        assert!(load().is_err());
        Ok(())
    }
}
