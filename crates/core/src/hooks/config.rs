use super::{
    Hooks, Kind, invalid,
    matcher::Matcher,
    trust::{Config, Trust, local_path, overlaps},
};
use crate::{
    lock_directories,
    plugins::{hook_root, identifier},
};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const HANDLER_LIMIT: usize = 64;

pub(super) struct Handler {
    pub kind: Kind,
    pub name: String,
    pub matcher: Option<Matcher>,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
    pub local: Option<Config>,
    pub plugin: Option<Arc<PluginHook>>,
}

pub(super) struct PluginHook {
    pub root: PathBuf,
    pub data: PathBuf,
    store: PathBuf,
    key: String,
}

impl PluginHook {
    pub fn recheck(&self, workspace: &Path) -> io::Result<()> {
        if hook_root(&self.store, workspace, &self.key)?.as_ref() != Some(&self.root) {
            return Err(invalid());
        }
        Ok(())
    }
}

fn same_path(path: &str, root: &Path) -> bool {
    let Some(canonical) = root.to_str() else {
        return false;
    };
    #[cfg(windows)]
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    #[cfg(windows)]
    let canonical = canonical.strip_prefix(r"\\?\").unwrap_or(canonical);
    path == canonical
}

impl Hooks {
    /// Load only the private store by default. A project cannot add a handler
    /// by committing files or by setting its own trust fields. Freeze argv here.
    pub fn discover(store: &Path, workspace: &Path) -> Self {
        match Self::load(store, workspace) {
            Ok(hooks) => hooks,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    eprintln!("Flint hooks: rejected private configuration");
                }
                Self::default()
            }
        }
    }

    fn load(store: &Path, workspace: &Path) -> io::Result<Self> {
        local_path(store)?;
        let _store_guard = lock_directories(store)?;
        let store = fs::canonicalize(store)?;
        // Resolve host aliases (such as macOS /var) only at the workspace
        // boundary. Walk every config and plugin below it without following links.
        local_path(workspace)?;
        let root = fs::canonicalize(workspace)?;
        local_path(&root)?;
        let _root_guard = lock_directories(&root)?;
        if overlaps(&root, &store) {
            return Err(invalid());
        }
        let (private, mut global) = Config::load(&store, None)?;
        let files = global
            .get_mut("trustedFiles")
            .map(Value::take)
            .unwrap_or_default();
        let mut hooks = Self {
            root_alias: (workspace != root).then(|| workspace.to_owned()),
            root,
            trust: Trust { private, files },
            ..Self::default()
        };
        hooks.append(&global, None, None)?;
        let Some(grants) = global["trustedWorkspaces"].as_array() else {
            return Ok(hooks);
        };
        let Some(configs) = grants
            .iter()
            .find(|entry| {
                entry["path"]
                    .as_str()
                    .is_some_and(|path| same_path(path, &hooks.root))
            })
            .and_then(|entry| entry["configs"].as_object())
        else {
            return Ok(hooks);
        };
        // Walk the allowlist, never enumerate an untrusted plugin directory.
        let mut entries: Vec<_> = configs.iter().collect();
        entries.sort_by_key(|(key, _)| *key);
        for (key, hash) in entries.into_iter().take(32) {
            if hooks.local(&store, key, hash).is_err() {
                eprintln!("Flint hooks: rejected workspace configuration or changed digest");
            }
        }
        Ok(hooks)
    }

    fn local(&mut self, store: &Path, key: &str, hash: &Value) -> io::Result<()> {
        let dir = self.root.join(".flint");
        let hash = hash.as_str().ok_or_else(invalid)?;
        let (dir, plugin) = if key == ".flint/hooks.json" {
            (dir, None)
        } else {
            let Some(root) = hook_root(store, &self.root, key)? else {
                return Ok(());
            };
            let name = root.file_name().ok_or_else(invalid)?;
            let mut id = blake3::Hasher::new();
            id.update(self.root.as_os_str().as_encoded_bytes());
            id.update(&[0]);
            // Preserve existing workspace data directories. Global bundles
            // have a distinct namespace, even when the directory name matches.
            if key.starts_with("plugins/") {
                id.update(b"global\0");
            }
            id.update(name.as_encoded_bytes());
            let data = store
                .join("hook-data")
                .join(id.finalize().to_hex().as_str());
            let plugin = PluginHook {
                root: root.clone(),
                data,
                store: store.to_owned(),
                key: key.to_owned(),
            };
            (root, Some(Arc::new(plugin)))
        };
        let (local, source) = Config::load(&dir, Some(hash))?;
        self.append(&source, Some(local), plugin)
    }

    fn append(
        &mut self,
        source: &Value,
        local: Option<Config>,
        plugin: Option<Arc<PluginHook>>,
    ) -> io::Result<()> {
        let events = source
            .get("hooks")
            .unwrap_or(source)
            .as_object()
            .ok_or_else(invalid)?;
        for (key, groups) in events {
            if matches!(key.as_str(), "trustedWorkspaces" | "trustedFiles") {
                continue;
            }
            let Some(kind) = Kind::parse(key) else {
                eprintln!("Flint hooks: unknown event");
                continue;
            };
            let Some(groups) = groups.as_array() else {
                eprintln!("Flint hooks: expected an array of named hooks");
                continue;
            };
            for group in groups {
                if group["enabled"] != true {
                    continue;
                }
                let Some(name) = group["name"].as_str().filter(|s| identifier(s)) else {
                    eprintln!("Flint hooks: missing or invalid name");
                    continue;
                };
                let commands = match group.get("hooks").or_else(|| group.get("handlers")) {
                    Some(Value::Array(items)) => items.as_slice(),
                    None => std::slice::from_ref(group),
                    _ => {
                        eprintln!("Flint hooks: invalid handlers for {name}");
                        continue;
                    }
                };
                for item in commands {
                    if self.handlers.len() >= HANDLER_LIMIT {
                        eprintln!("Flint hooks: handler limit reached");
                        return Ok(());
                    }
                    if item.get("enabled").is_some_and(|v| v != true) {
                        continue;
                    }
                    match Handler::parse(kind, name, group, item, local.clone(), plugin.clone()) {
                        Ok(handler) => self.handlers.push(handler),
                        Err(_) => eprintln!("Flint hooks: invalid handler for {name}"),
                    }
                }
            }
        }
        Ok(())
    }
}

impl Handler {
    fn parse(
        kind: Kind,
        name: &str,
        group: &Value,
        item: &Value,
        local: Option<Config>,
        plugin: Option<Arc<PluginHook>>,
    ) -> io::Result<Self> {
        if item["type"] != "command" {
            return Err(invalid());
        }
        let matcher = match item.get("matcher").or_else(|| group.get("matcher")) {
            Some(Value::String(s)) if kind.is_tool() => Some(Matcher::compile(s)?),
            None => None,
            _ => return Err(invalid()),
        };
        let program = PathBuf::from(item["command"].as_str().ok_or_else(invalid)?);
        local_path(&program)?;
        let args = match item.get("args") {
            Some(Value::Array(args)) if args.len() <= 64 => args
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.contains('\0'))
                        .map(str::to_owned)
                        .ok_or_else(invalid)
                })
                .collect::<io::Result<_>>()?,
            None => Vec::new(),
            _ => return Err(invalid()),
        };
        let timeout = match item.get("timeoutMs") {
            Some(ms) => Duration::from_millis(ms.as_u64().ok_or_else(invalid)?),
            None => Duration::from_secs(match item.get("timeout") {
                Some(secs) => secs.as_u64().ok_or_else(invalid)?,
                None => 30,
            }),
        };
        if timeout.is_zero() || timeout > Duration::from_secs(120) {
            return Err(invalid());
        }
        let name = if let Some(plugin) = &plugin {
            let dir = plugin
                .root
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(invalid)?;
            format!("{dir}:{name}")
        } else {
            name.to_owned()
        };
        Ok(Self {
            kind,
            name,
            matcher,
            program,
            args,
            timeout,
            local,
            plugin,
        })
    }
}
