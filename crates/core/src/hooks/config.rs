use super::{Hooks, Kind, invalid, matcher::Matcher};
use crate::path_guard::{lock_directories, lock_parent};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

const CONFIG_LIMIT: u64 = 64 * 1024;
const HANDLER_LIMIT: usize = 64;

pub(super) struct Handler {
    pub kind: Kind,
    pub name: String,
    pub matcher: Option<Matcher>,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
    pub plugin: Option<(PathBuf, PathBuf)>,
}

fn read_config(dir: &Path, expected: Option<&str>) -> io::Result<Value> {
    let path = dir.join("hooks.json");
    let _locks = lock_parent(&path)?;
    #[cfg(unix)]
    let file = {
        use flint_cli_host::unix_fs;
        let file = unix_fs::open_file(&unix_fs::pin(dir)?, "hooks.json".as_ref(), false)?;
        if std::os::unix::fs::MetadataExt::nlink(&file.metadata()?) != 1 {
            return Err(invalid());
        }
        file
    };
    #[cfg(windows)]
    let file = {
        let file = crate::path_guard::open_regular(fs::File::options().read(true), &path)?;
        if winapi_util::file::information(&file)?.number_of_links() != 1 {
            return Err(invalid());
        }
        file
    };
    let mut bytes = Vec::new();
    file.take(CONFIG_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CONFIG_LIMIT
        || expected.is_some_and(|hash| blake3::hash(&bytes).to_hex().as_str() != hash)
    {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

fn identifier(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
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

pub(super) fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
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
        let _store_guard = lock_directories(store)?;
        let _root_guard = lock_directories(workspace)?;
        let store = fs::canonicalize(store)?;
        let root = fs::canonicalize(workspace)?;
        if overlaps(&root, &store) {
            return Err(invalid());
        }
        let global = read_config(&store, None)?;
        let mut hooks = Self {
            root,
            ..Self::default()
        };
        hooks.append(&global, None)?;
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
            let name = key
                .strip_prefix(".flint/plugins/")
                .and_then(|s| s.strip_suffix("/hooks.json"))
                .filter(|s| identifier(s))
                .ok_or_else(invalid)?;
            let root = dir.join("plugins").join(name);
            let mut id = blake3::Hasher::new();
            id.update(self.root.as_os_str().as_encoded_bytes());
            id.update(&[0]);
            id.update(name.as_bytes());
            let data = store
                .join("hook-data")
                .join(id.finalize().to_hex().as_str());
            (root.clone(), Some((root, data)))
        };
        self.append(&read_config(&dir, Some(hash))?, plugin)
    }

    fn append(&mut self, source: &Value, plugin: Option<(PathBuf, PathBuf)>) -> io::Result<()> {
        let events = source
            .get("hooks")
            .unwrap_or(source)
            .as_object()
            .ok_or_else(invalid)?;
        for (key, groups) in events {
            if key == "trustedWorkspaces" {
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
                    match Handler::parse(kind, name, group, item, plugin.clone()) {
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
        plugin: Option<(PathBuf, PathBuf)>,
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
        if !program.is_absolute()
            || program
                .components()
                .any(|p| p == std::path::Component::ParentDir)
        {
            return Err(invalid());
        }
        #[cfg(windows)]
        if !matches!(program.components().next(), Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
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
        Ok(Self {
            kind,
            name: name.to_owned(),
            matcher,
            program,
            args,
            timeout,
            plugin,
        })
    }
}
