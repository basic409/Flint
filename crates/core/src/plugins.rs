//! Local plugin bundles. Discovery never registers a command or an MCP server.
//! The private store is supplied by the host, never by a bundle or the model.
use crate::{
    PrefixEntry,
    hooks::trust::{CONFIG_LIMIT, local_path, open, overlaps, read},
    lock_directories,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const CONFIG: &str = "config.json";
const MAX_ENTRIES: usize = 128;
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
    pub scope: Scope,
    /// Absent only for legacy workspace hook directories.
    pub manifest: Option<Manifest>,
    pub enabled: bool,
    pub has_hooks: bool,
    pub has_mcp_config: bool,
    pub skills: Vec<Markdown>,
    pub rules: Vec<Markdown>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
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
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if !value.is_object() {
        return Err(invalid());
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
                        .ok_or_else(invalid)
                })
                .transpose()
        };
        Ok(Self {
            name: text("name")?.unwrap_or_else(|| dir_name.to_owned()),
            description: text("description")?,
            version: text("version")?,
            author: text("author")?,
            homepage: text("homepage")?,
            repository: text("repository")?,
            disabled: value
                .get("disabled")
                .map(|v| v.as_bool().ok_or_else(invalid))
                .transpose()?
                .unwrap_or(false),
        })
    }
}

fn preferences(store: &Path) -> io::Result<Value> {
    let config = object(&store.join(CONFIG))?.unwrap_or_else(|| json!({}));
    if let Some(plugins) = config.get("plugins") {
        for options in plugins.as_object().ok_or_else(invalid)?.values() {
            if !options.is_object() || options.get("enabled").is_some_and(|v| !v.is_boolean()) {
                return Err(invalid());
            }
        }
    }
    Ok(config)
}

/// Persist an explicit choice, even if the plugin is currently uninstalled.
/// The host must pass its existing private store. Never write inside a bundle.
pub fn set_enabled(store: &Path, dir_name: &str, enabled: bool) -> io::Result<()> {
    static WRITER: Mutex<()> = Mutex::new(());
    if !identifier(dir_name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    local_path(store)?;
    let _guard = lock_directories(store)?;
    let _writer = WRITER.lock().map_err(|_| invalid())?;
    let mut config = preferences(store)?;
    config["plugins"][dir_name]["enabled"] = Value::Bool(enabled);
    let bytes = serde_json::to_vec_pretty(&config).map_err(|_| invalid())?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err(invalid());
    }
    publish(store, &bytes)
}

fn publish(store: &Path, bytes: &[u8]) -> io::Result<()> {
    let nonce =
        getrandom::u64().map_err(|_| io::Error::other("plugin config nonce unavailable"))?;
    let stage = format!(".plugins-{nonce:016x}.tmp");
    #[cfg(unix)]
    use flint_cli_host::unix_fs;
    #[cfg(unix)]
    let parent = unix_fs::pin(store)?;
    #[cfg(unix)]
    let mut file = unix_fs::create_stage(&parent, stage.as_ref())?;
    #[cfg(windows)]
    let mut file = fs::File::create_new(store.join(&stage))?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            unix_fs::publish(&parent, stage.as_ref(), CONFIG.as_ref(), true)
        }
        #[cfg(windows)]
        {
            fs::rename(store.join(&stage), store.join(CONFIG))
        }
    })();
    if result.is_err() {
        #[cfg(unix)]
        let _ = unix_fs::remove(&parent, stage.as_ref());
        #[cfg(windows)]
        let _ = fs::remove_file(store.join(stage));
    }
    result
}

// Select by directory identity before applying defaults or looking for assets.
// A disabled or malformed workspace copy must never activate a global fallback.
struct Bundle {
    root: PathBuf,
    scope: Scope,
    manifest: Option<Manifest>,
    enabled: bool,
}

fn resolve(store: &Path, workspace: &Path, name: &str, config: &Value) -> io::Result<Bundle> {
    if !identifier(name) {
        return Err(invalid());
    }
    let local = workspace.join(".flint/plugins").join(name);
    let (root, scope, _locks) = match lock_directories(&local) {
        Ok(locks) => (local, Scope::Workspace, locks),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let global = store.join("plugins").join(name);
            let locks = lock_directories(&global)?;
            (global, Scope::Global, locks)
        }
        Err(e) => return Err(e),
    };
    // Reject alternate spellings on case-insensitive volumes. A grant and
    // a preference must both use the installed directory's actual name.
    if fs::canonicalize(&root)?.file_name() != root.file_name() {
        return Err(invalid());
    }
    let manifest = match object(&root.join("plugin.json"))? {
        Some(value) => Some(Manifest::parse(value, name)?),
        None if scope == Scope::Workspace && open(&root.join("hooks.json")).is_ok() => None,
        None => return Err(invalid()),
    };
    let enabled = config["plugins"][name]["enabled"]
        .as_bool()
        .unwrap_or_else(|| !manifest.as_ref().is_some_and(|m| m.disabled));
    Ok(Bundle {
        root,
        scope,
        manifest,
        enabled,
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
        .ok_or_else(invalid)?;
    let bundle = resolve(store, workspace, name, &preferences(store)?)?;
    Ok((bundle.scope == scope && bundle.enabled).then_some(bundle.root))
}

fn entries(path: &Path) -> io::Result<BTreeSet<String>> {
    let _locks = match lock_directories(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        other => other?,
    };
    let mut names = BTreeSet::new();
    for (index, entry) in fs::read_dir(path)?.enumerate() {
        if index >= MAX_ENTRIES {
            return Err(invalid());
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

fn markdown(root: &Path, name: &str, kind: &str, budget: &mut usize) -> Vec<Markdown> {
    let dir = root.join(kind);
    entries(&dir)
        .unwrap_or_default()
        .into_iter()
        .take(*budget)
        .filter_map(|entry| {
            *budget -= 1;
            let leaf = match kind {
                "skills" if asset_name(&entry) => format!("{entry}/SKILL.md"),
                "rules" if entry.strip_suffix(".md").is_some_and(asset_name) => entry,
                _ => return None,
            };
            let path = dir.join(&leaf);
            open(&path).ok()?;
            Some(Markdown {
                key: format!("plugins/{name}/{kind}/{leaf}"),
                path,
            })
        })
        .collect()
}

/// List effective bundles in directory-name order, including disabled bundles.
/// Inventory checks file types only. It does not parse or trust bundled commands.
pub fn discover(store: &Path, workspace: &Path) -> io::Result<Vec<Plugin>> {
    scan(store, workspace, false)
}

fn scan(store: &Path, workspace: &Path, active_only: bool) -> io::Result<Vec<Plugin>> {
    local_path(store)?;
    local_path(workspace)?;
    let _store_guard = lock_directories(store)?;
    let store = fs::canonicalize(store)?;
    let workspace = fs::canonicalize(workspace)?;
    local_path(&workspace)?;
    let _root_guard = lock_directories(&workspace)?;
    if overlaps(&store, &workspace) {
        return Err(invalid());
    }
    let config = preferences(&store)?;
    let mut names = entries(&workspace.join(".flint/plugins"))?;
    names.extend(entries(&store.join("plugins"))?);
    let mut plugins = Vec::new();
    let mut budget = MAX_MARKDOWN_FILES;
    for dir_name in names {
        let Ok(bundle) = resolve(&store, &workspace, &dir_name, &config) else {
            continue;
        };
        if active_only && !bundle.enabled {
            continue;
        }
        let root = &bundle.root;
        let mut plugin = Plugin {
            has_hooks: open(&root.join("hooks.json")).is_ok(),
            has_mcp_config: false,
            skills: Vec::new(),
            rules: Vec::new(),
            enabled: bundle.enabled,
            scope: bundle.scope,
            manifest: bundle.manifest,
            dir_name,
        };
        if plugin.manifest.is_some() {
            plugin.has_mcp_config = open(&root.join("mcp_config.json")).is_ok();
            plugin.rules = markdown(root, &plugin.dir_name, "rules", &mut budget);
            plugin.skills = markdown(root, &plugin.dir_name, "skills", &mut budget);
        }
        plugins.push(plugin);
    }
    Ok(plugins)
}

/// Produce bounded, source-labelled prompt entries for workspace turns.
/// Markdown is untrusted context. No manifest or MCP configuration is exported.
pub fn instructions(store: &Path, workspace: &Path) -> io::Result<Vec<PrefixEntry>> {
    let mut result = Vec::new();
    let mut remaining = CONFIG_LIMIT as usize;
    for asset in scan(store, workspace, true)?
        .into_iter()
        .flat_map(|plugin| plugin.rules.into_iter().chain(plugin.skills))
        .take(MAX_ENTRIES)
    {
        let Ok(text) =
            read(&asset.path).and_then(|data| String::from_utf8(data).map_err(|_| invalid()))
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
