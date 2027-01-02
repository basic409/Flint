//! Plugin discovery and preferences use the same local files as the desktop.
use super::{ARGUMENT, LocalHistoryEndpoint, MISSING, Result, display, failure, line};
use flint_daemon::{
    PrivateDir,
    plugins::{self, Plugin, Scope},
};
use serde::Serialize;
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

mod scaffold;
#[cfg(test)]
mod tests;

pub(super) const HELP: &str = "\
  flint plugins list [--workspace PATH] [--json]
                                            列出工作区和全局插件、组件与诊断
  flint plugins enable|disable|reset ID [--workspace PATH] [--json]
                                            按 ID 跨工作区启停，reset 恢复清单默认值
  flint plugins init NAME [--scope workspace|global] [--workspace PATH] [--force]
                                            默认创建工作区插件，--force 仅覆盖四个模板文件

插件命令使用本地目录，默认当前目录。ID 对应插件目录名，工作区副本遮蔽同名全局副本。
init --scope global 可用 --workspace 检查遮蔽。每个插件目录最多 128 个条目，钩子需单独授信。
NAME 仅允许 1–64 个 ASCII 字母、数字、短横线或下划线，不能以短横线开头或使用保留设备名。";

pub(super) struct Options<'a> {
    operation: Operation<'a>,
    workspace: Option<&'a str>,
    json: bool,
}

enum Operation<'a> {
    List,
    Set(&'a str, Option<bool>),
    Init(&'a str, Scope, bool),
}

pub(super) fn parse<'a>(args: &[&'a str]) -> Option<Options<'a>> {
    let (mut operation, mut rest) = match args {
        ["list", rest @ ..] => (Operation::List, rest),
        ["enable", id, rest @ ..] => (Operation::Set(id, Some(true)), rest),
        ["disable", id, rest @ ..] => (Operation::Set(id, Some(false)), rest),
        ["reset", id, rest @ ..] => (Operation::Set(id, None), rest),
        ["init", name, rest @ ..] => (Operation::Init(name, Scope::Workspace, false), rest),
        _ => return None,
    };
    let mut workspace = None;
    let mut json = false;
    let mut scoped = false;
    while !rest.is_empty() {
        rest = match (&mut operation, rest) {
            (_, ["--workspace", path, tail @ ..])
                if workspace.is_none()
                    && !path.trim().is_empty()
                    && !path.starts_with('-')
                    && !path.contains(char::is_control) =>
            {
                workspace = Some(*path);
                tail
            }
            (Operation::Init(_, scope, _), ["--scope", value, tail @ ..]) if !scoped => {
                *scope = match *value {
                    "workspace" => Scope::Workspace,
                    "global" => Scope::Global,
                    _ => return None,
                };
                scoped = true;
                tail
            }
            (Operation::Init(_, _, force), ["--force", tail @ ..]) if !*force => {
                *force = true;
                tail
            }
            (Operation::List | Operation::Set(..), ["--json", tail @ ..]) if !json => {
                json = true;
                tail
            }
            _ => return None,
        };
    }
    Some(Options {
        operation,
        workspace,
        json,
    })
}

fn identifier(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with("--")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn workspace(path: &str) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(failure(ARGUMENT, "插件工作区必须是本地目录"));
    }
    if !path.is_dir() {
        return Err(failure(MISSING, "工作区目录不存在，请核对 --workspace"));
    }
    Ok(path)
}

pub(super) fn run(
    options: Options<'_>,
    endpoint: &LocalHistoryEndpoint,
    out: &mut dyn Write,
) -> Result<()> {
    use Operation::*;
    match options.operation {
        Init(name, ..)
            if !identifier(name) || name.starts_with('-') || scaffold::reserved(name) =>
        {
            return Err(failure(
                ARGUMENT,
                "插件名称限 1–64 个 ASCII 字母、数字、短横线或下划线，不能以短横线开头或使用保留设备名",
            ));
        }
        Set(id, _) if !identifier(id) => {
            return Err(failure(
                ARGUMENT,
                "插件 ID 仅允许 1–64 个 ASCII 字母、数字、短横线或下划线，不能以 -- 开头",
            ));
        }
        _ => {}
    }
    let root = match (options.workspace, &options.operation) {
        (None, Init(_, Scope::Global, _)) => None,
        (path, _) => Some(workspace(path.unwrap_or("."))?),
    };
    let store = endpoint
        .store_directory()
        .ok_or_else(|| failure(MISSING, "未找到 Flint 私有目录"))?;
    // On first use create only the private leaf, with the desktop's permissions.
    if !store.try_exists()? {
        PrivateDir::ensure(store).map_err(|_| failure(1, "无法创建 Flint 私有目录"))?;
    }
    let _private = PrivateDir::open(store)
        .map_err(|_| failure(1, "无法验证 Flint 私有目录，请检查权限与路径"))?;
    let inventory = plugins::inventory(store, root.as_deref()).map_err(|e| {
        failure(
            1,
            format!("无法读取插件清单，请检查工作区、私有目录和 config.json：{e}"),
        )
    })?;
    match options.operation {
        Init(name, scope, force) => {
            let base = match scope {
                Scope::Workspace => root
                    .as_deref()
                    .ok_or_else(|| failure(MISSING, "未找到工作区"))?,
                Scope::Global => store,
            };
            scaffold::create(store, base, name, scope, force, out)?;
            if scope == Scope::Global
                && let Some(root) = root
                && fs::symlink_metadata(root.join(".flint/plugins").join(name)).is_ok()
            {
                writeln!(out, "提示：此工作区的同名插件遮蔽了全局副本。")?;
            }
            Ok(())
        }
        Set(id, enabled) => set(store, &inventory.plugins, id, enabled, options.json, out),
        List => list(inventory, store, root.as_deref(), options.json, out),
    }
}

fn set(
    store: &Path,
    installed: &[Plugin],
    id: &str,
    enabled: Option<bool>,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let plugin = installed.iter().find(|p| p.dir_name == id).ok_or_else(|| {
        failure(
            MISSING,
            format!("插件 {id} 不存在或不可用，请运行 flint plugins list 检查 ID 和诊断"),
        )
    })?;
    plugins::set_enabled(store, id, enabled)
        .map_err(|e| failure(1, format!("无法保存插件偏好：{e}")))?;
    let mut row = Row::from(plugin);
    row.enabled_override = enabled;
    row.enabled = enabled.unwrap_or_else(|| !plugin.manifest.as_ref().is_some_and(|m| m.disabled));
    if json {
        line(out, &row)
    } else {
        let shadow = if row.shadows_global {
            ", shadows global"
        } else {
            ""
        };
        writeln!(
            out,
            "{id}  {}  ({})  {}{shadow}  按 ID 跨工作区生效",
            row.status(),
            row.source(),
            row.scope,
        )?;
        Ok(())
    }
}

fn list(
    inventory: plugins::Inventory,
    store: &Path,
    root: Option<&Path>,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let rows = inventory.plugins.iter().map(Row::from).collect::<Vec<_>>();
    let store = fs::canonicalize(store)?;
    let root = root.map(fs::canonicalize).transpose()?;
    let diagnostics = inventory
        .diagnostics
        .iter()
        .map(|issue| {
            let path = issue
                .path
                .strip_prefix(&store)
                .ok()
                .or_else(|| root.as_ref().and_then(|r| issue.path.strip_prefix(r).ok()))
                .unwrap_or(Path::new("plugins"));
            Diagnostic {
                path: display::plain(&path.to_string_lossy().replace('\\', "/")),
                reason: display::plain(&issue.reason),
            }
        })
        .collect::<Vec<_>>();
    if json {
        return line(out, &json!({"plugins": rows, "diagnostics": diagnostics}));
    }
    let width = rows.iter().map(|r| r.id.len()).max().unwrap_or(0).max(2);
    writeln!(
        out,
        "{:width$}  SCOPE      STATE     SOURCE    HOOKS  SKILLS  RULES  MCP  SHADOWED",
        "ID"
    )?;
    if rows.is_empty() && diagnostics.is_empty() {
        writeln!(out, "暂无插件，可运行 flint plugins init demo 创建示例插件")?;
    }
    for row in rows {
        writeln!(
            out,
            "{:width$}  {:9}  {:8}  {:8}  {:5}  {:6}  {:5}  {:3}  {}",
            row.id,
            row.scope,
            row.status(),
            row.source(),
            row.hooks,
            row.skills,
            row.rules,
            row.mcp,
            if row.shadows_global { "global" } else { "-" }
        )?;
    }
    for issue in diagnostics {
        writeln!(out, "! {}  {}", issue.path, issue.reason)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct Diagnostic {
    path: String,
    reason: String,
}

#[derive(Serialize)]
struct Row<'a> {
    id: &'a str,
    scope: &'static str,
    enabled: bool,
    enabled_override: Option<bool>,
    shadows_global: bool,
    hooks: u8,
    skills: usize,
    rules: usize,
    mcp: u8,
}

impl<'a> From<&'a Plugin> for Row<'a> {
    fn from(p: &'a Plugin) -> Self {
        Self {
            id: &p.dir_name,
            scope: match p.scope {
                Scope::Workspace => "workspace",
                Scope::Global => "global",
            },
            enabled: p.enabled,
            enabled_override: p.enabled_override,
            shadows_global: p.shadows_global,
            hooks: u8::from(p.has_hooks),
            skills: p.skills.len(),
            rules: p.rules.len(),
            mcp: u8::from(p.has_mcp_config),
        }
    }
}

impl Row<'_> {
    fn status(&self) -> &'static str {
        if self.enabled { "enabled" } else { "disabled" }
    }

    fn source(&self) -> &'static str {
        if self.enabled_override.is_some() {
            "override"
        } else {
            "default"
        }
    }
}
