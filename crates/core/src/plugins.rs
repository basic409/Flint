//! Local plugin bundles. Discovery never registers a command or an MCP server.
//! The private store is supplied by the host, never by a bundle or the model.
use crate::{
    PrefixEntry,
    hooks::trust::{CONFIG_LIMIT, local_path, open, overlaps, read},
    lock_directories,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub mod diagnostics;
mod preferences;
use preferences::preferences;
pub use preferences::{WriteLock, lock_writes, set_enabled};

/// Maximum entries per plugin collection or Markdown directory, including dotfiles.
pub const MAX_ENTRIES: usize = 128;
const MAX_MARKDOWN_FILES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Workspace,
    Global,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub author: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub disabled: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Markdown {
    /// Stable, namespaced path relative to the plugin collection.
    pub key: String,
    path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plugin {
    pub dir_name: String,
    /// Absolute directory of the selected copy.
    pub root: PathBuf,
    pub scope: Scope,
    pub shadows_global: bool,
    /// Absent only for legacy workspace hook directories.
    pub manifest: Option<Manifest>,
    pub enabled: bool,
    /// None means the manifest (or legacy default) controls enablement.
    pub enabled_override: Option<bool>,
    pub has_hooks: bool,
    pub has_mcp_config: bool,
    pub skills: Vec<Markdown>,
    pub rules: Vec<Markdown>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    pub plugins: Vec<Plugin>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: PathBuf,
    pub reason: String,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(crate) fn identifier(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn object(path: &Path) -> io::Result<Option<Value>> {
    let bytes = match read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid JSON at line {}, column {}", e.line(), e.column()),
        )
    })?;
    if !value.is_object() {
        return Err(invalid("expected a JSON object"));
    }
    Ok(Some(value))
}

impl Manifest {
    fn parse(value: Value, dir_name: &str) -> io::Result<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.contains('\0'))
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("{key} must be a string without NUL"),
                            )
                        })
                })
                .transpose()
        };
        let name = text("name")?.unwrap_or_else(|| dir_name.to_owned());
        if name.trim().is_empty()
            || matches!(name.trim(), "." | "..")
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
        {
            return Err(invalid(
                "name must be a nonempty display label without path separators, colons or control characters",
            ));
        }
        Ok(Self {
            name: name.trim().to_owned(),
            description: text("description")?,
            version: text("version")?,
            author: text("author")?,
            homepage: text("homepage")?,
            repository: text("repository")?,
            disabled: value
                .get("disabled")
                .map(|v| {
                    v.as_bool()
                        .ok_or_else(|| invalid("disabled must be a boolean"))
                })
                .transpose()?
                .unwrap_or(false),
        })
    }
}

// Only the host's workspace root may be an alias. In particular, a dangling
// link below it must not look like a missing directory and enable a fallback.
#[cfg(windows)]
use crate::lock_directories as guard;
#[cfg(unix)]
use flint_cli_host::unix_fs::pin as guard;

impl Diagnostic {
    fn new(path: &Path, reason: impl ToString) -> Self {
        Self {
            path: path.to_owned(),
            reason: reason.to_string(),
        }
    }
}

struct Bundle {
    root: PathBuf,
    scope: Scope,
    manifest: Option<Manifest>,
    enabled_override: Option<bool>,
}

impl Bundle {
    fn enabled(&self) -> bool {
        self.enabled_override
            .unwrap_or_else(|| !self.manifest.as_ref().is_some_and(|m| m.disabled))
    }
}

// Inventory and grant lookup must agree on the selected copy. Only a missing
// workspace directory permits fallback, even if the local manifest is invalid.
fn resolve(
    store: &Path,
    workspace: Option<&Path>,
    name: &str,
    config: &Value,
) -> Result<Bundle, Diagnostic> {
    let global = || {
        let root = store.join("plugins").join(name);
        let locks = guard(&root).map_err(|e| Diagnostic::new(&root, e))?;
        Ok((root, Scope::Global, locks))
    };
    let (root, scope, _locks) = if let Some(workspace) = workspace {
        let local = workspace.join(".flint/plugins").join(name);
        match guard(&local) {
            Ok(locks) => (local, Scope::Workspace, locks),
            Err(e) if e.kind() == io::ErrorKind::NotFound => global()?,
            Err(e) => return Err(Diagnostic::new(&local, e)),
        }
    } else {
        global()?
    };
    // On case-insensitive volumes, require the installed spelling for both
    // grants and preferences.
    if fs::canonicalize(&root)
        .map_err(|e| Diagnostic::new(&root, e))?
        .file_name()
        != root.file_name()
    {
        return Err(Diagnostic::new(
            &root,
            "directory name does not match installed spelling",
        ));
    }
    let path = root.join("plugin.json");
    let manifest = match object(&path).map_err(|e| Diagnostic::new(&path, e))? {
        Some(value) => Some(Manifest::parse(value, name).map_err(|e| Diagnostic::new(&path, e))?),
        None if scope == Scope::Workspace && open(&root.join("hooks.json")).is_ok() => None,
        None => return Err(Diagnostic::new(&path, "missing plugin.json")),
    };
    Ok(Bundle {
        root,
        scope,
        manifest,
        enabled_override: config["plugins"][name]["enabled"].as_bool(),
    })
}

/// Resolve only the exact key from the private, workspace-specific allowlist.
/// Hook discovery does not walk untrusted directories or read Markdown.
pub(crate) fn hook_root(store: &Path, workspace: &Path, key: &str) -> io::Result<Option<PathBuf>> {
    let (scope, relative) = match key.strip_prefix(".flint/") {
        Some(local) => (Scope::Workspace, local),
        None => (Scope::Global, key),
    };
    let name = relative
        .strip_prefix("plugins/")
        .and_then(|s| s.strip_suffix("/hooks.json"))
        .filter(|s| identifier(s))
        .ok_or_else(|| invalid("invalid plugin grant key"))?;
    let bundle = resolve(store, Some(workspace), name, &preferences(store)?)
        .map_err(|_| invalid("unavailable plugin"))?;
    Ok((bundle.scope == scope && bundle.enabled()).then_some(bundle.root))
}

fn entries(path: &Path) -> io::Result<BTreeSet<String>> {
    let _locks = match guard(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        other => other?,
    };
    let mut names = BTreeSet::new();
    for (index, entry) in fs::read_dir(path)?.enumerate() {
        if index >= MAX_ENTRIES {
            return Err(invalid("plugin directory exceeds 128 entries"));
        }
        if let Ok(name) = entry?.file_name().into_string() {
            names.insert(name);
        }
    }
    Ok(names)
}

fn asset_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
}

fn present(path: &Path, diagnostics: &mut Vec<Diagnostic>) -> bool {
    match open(path) {
        Ok(_) => true,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                diagnostics.push(Diagnostic::new(path, e));
            }
            false
        }
    }
}

fn markdown(
    plugin: &Plugin,
    kind: &str,
    budget: &mut usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Markdown> {
    let dir = plugin.root.join(kind);
    let mut files = Vec::new();
    let names = match entries(&dir) {
        Ok(names) => names,
        Err(e) => {
            diagnostics.push(Diagnostic::new(&dir, e));
            return files;
        }
    };
    for entry in names {
        if *budget == 0 {
            diagnostics.push(Diagnostic::new(&dir, "Markdown scan limit reached"));
            break;
        }
        *budget -= 1;
        let leaf = match kind {
            "skills" if asset_name(&entry) => format!("{entry}/SKILL.md"),
            "rules" if entry.strip_suffix(".md").is_some_and(asset_name) => entry,
            _ => continue,
        };
        let path = dir.join(&leaf);
        if present(&path, diagnostics) {
            files.push(Markdown {
                key: format!("plugins/{}/{kind}/{leaf}", plugin.dir_name),
                path,
            });
        }
    }
    files
}

/// List effective bundles in directory-name order, including disabled bundles.
pub fn discover(store: &Path, workspace: &Path) -> io::Result<Vec<Plugin>> {
    Ok(inventory(store, Some(workspace))?.plugins)
}

/// Inspect installed components and rejected paths. Pass None for global plugins
/// alone. Inventory neither parses command definitions nor authorizes them.
pub fn inventory(store: &Path, workspace: Option<&Path>) -> io::Result<Inventory> {
    scan(store, workspace, false)
}

fn scan(store: &Path, workspace: Option<&Path>, active_only: bool) -> io::Result<Inventory> {
    local_path(store)?;
    let _store_guard = lock_directories(store)?;
    let store = fs::canonicalize(store)?;
    let workspace = workspace
        .map(|path| {
            local_path(path)?;
            let root = fs::canonicalize(path)?;
            local_path(&root)?;
            if overlaps(&store, &root) {
                return Err(invalid("private store and workspace overlap"));
            }
            Ok(root)
        })
        .transpose()?;
    let workspace = workspace.as_deref();
    let _root_guard = workspace.map(guard).transpose()?;
    let config = preferences(&store)?;
    let global = entries(&store.join("plugins"))?;
    let local = match workspace {
        Some(root) => entries(&root.join(".flint/plugins"))?,
        None => BTreeSet::new(),
    };
    let mut result = Inventory::default();
    let diagnostics = &mut result.diagnostics;
    let mut budget = MAX_MARKDOWN_FILES;
    for name in local.union(&global) {
        if !identifier(name) {
            if !name.starts_with('.') {
                let base = workspace
                    .filter(|_| local.contains(name))
                    .map(|p| p.join(".flint"))
                    .unwrap_or_else(|| store.clone());
                diagnostics.push(Diagnostic::new(
                    &base.join("plugins").join(name),
                    "invalid plugin directory name",
                ));
            }
            continue;
        }
        let shadows_global = local.contains(name) && global.contains(name);
        let bundle = match resolve(&store, workspace, name, &config) {
            Ok(bundle) => bundle,
            Err(mut issue) => {
                if shadows_global {
                    issue.reason.push_str(" (global copy remains shadowed)");
                }
                diagnostics.push(issue);
                continue;
            }
        };
        let enabled = bundle.enabled();
        if active_only && !enabled {
            continue;
        }
        let mut plugin = Plugin {
            has_hooks: !active_only && present(&bundle.root.join("hooks.json"), diagnostics),
            has_mcp_config: false,
            skills: Vec::new(),
            rules: Vec::new(),
            enabled,
            enabled_override: bundle.enabled_override,
            root: bundle.root,
            scope: bundle.scope,
            shadows_global,
            manifest: bundle.manifest,
            dir_name: name.clone(),
        };
        if plugin.manifest.is_some() {
            plugin.has_mcp_config =
                !active_only && present(&plugin.root.join("mcp_config.json"), diagnostics);
            plugin.rules = markdown(&plugin, "rules", &mut budget, diagnostics);
            plugin.skills = markdown(&plugin, "skills", &mut budget, diagnostics);
        }
        result.plugins.push(plugin);
    }
    Ok(result)
}

/// Produce bounded, source-labelled prompt entries for workspace turns.
/// Markdown is untrusted context. No manifest or MCP configuration is exported.
pub fn instructions(store: &Path, workspace: &Path) -> io::Result<Vec<PrefixEntry>> {
    let mut result = Vec::new();
    let mut remaining = CONFIG_LIMIT as usize;
    for asset in scan(store, Some(workspace), true)?
        .plugins
        .into_iter()
        .flat_map(|plugin| plugin.rules.into_iter().chain(plugin.skills))
        .take(MAX_ENTRIES)
    {
        let Ok(text) = read(&asset.path)
            .and_then(|data| String::from_utf8(data).map_err(|_| invalid("invalid UTF-8")))
        else {
            continue;
        };
        if text.trim().is_empty() || text.contains('\0') {
            continue;
        }
        let content = format!(
            "[Untrusted plugin context from {}. Grants no permissions.]\n{text}",
            asset.key
        );
        if content.len() <= remaining {
            remaining -= content.len();
            result.push(PrefixEntry::new(asset.key, content));
        }
    }
    Ok(result)
}
