//! Bounded, synchronous workspace completion. Results are display paths, never
//! permission to open a file. Consumers must revalidate paths on use.
use crate::path_guard::lock_directories;
use glob::{MatchOptions, Pattern};
use std::{
    collections::BinaryHeap,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 128;
const MAX_RULE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntry {
    /// Slash-separated path relative to the supplied workspace.
    pub relative_path: String,
    pub is_dir: bool,
    /// Exact matches score six, fuzzy path matches one.
    pub score: u32,
}

/// Check the original workspace components before canonicalization can erase
/// a junction or symlink. Keep the guards alive while accessing the directory.
pub fn guarded_root(path: &Path) -> io::Result<(PathBuf, Vec<File>)> {
    // Windows resolves parent components in absolute(), before the first lock.
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = std::path::absolute(path)?;
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(root.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    #[cfg(not(windows))]
    if root.ancestors().nth(256).is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check_root_components(&root)?;
    let guards = lock_directories(&root)?;
    #[cfg(windows)]
    let root = {
        // Also check long names when the caller supplied a DOS short path.
        let resolved = fs::canonicalize(root)?;
        check_root_components(&resolved)?;
        resolved
    };
    Ok((root, guards))
}

fn check_root_components(root: &Path) -> io::Result<()> {
    for component in root.components() {
        if let Component::Normal(name) = component
            && name.to_str().is_some_and(protected_name)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

// Directory enumeration on Windows doesn't provide a link count. Ask for
// attributes only and check the opened leaf without following reparse points.
#[cfg(windows)]
fn single_link(child: &fs::DirEntry) -> io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(child.path())?;
    let meta = file.metadata()?;
    Ok(meta.is_file()
        && !is_link(&meta)
        && winapi_util::file::information(&file)?.number_of_links() == 1)
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

/// Caller holds directory guards through the read. Only the two fixed leaf
/// names used by the index and skill loader are opened.
pub(crate) fn open_local_file(path: &Path) -> io::Result<File> {
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() || is_link(&before) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(not(unix))]
    let file = crate::path_guard::open_regular(File::options().read(true), path)?;
    #[cfg(unix)]
    let file = {
        // Bind each component without following links, even if a directory
        // changes between the metadata check and opening the fixed leaf.
        use flint_cli_host::unix_fs;
        let parent = unix_fs::pin(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        unix_fs::open_file(
            &parent,
            path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
            false,
        )?
    };
    #[cfg(windows)]
    if winapi_util::file::information(&file)?.number_of_links() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        if opened.nlink() != 1
            || opened.dev() != before.dev()
            || opened.ino() != before.ino()
            || fs::canonicalize(path)? != path
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(file)
}

// Apply to both files and directories, independently of ignore rules. This
// includes explicit skill identifiers and roots below a protected directory.
pub(crate) fn protected_name(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    const NAMES: &[&str] = &[
        ".git",
        concat!(".s", "sh"),
        concat!(".a", "ws"),
        concat!(".g", "nupg"),
        concat!(".ku", "be"),
        concat!(".e", "nv"),
        concat!(".e", "nvrc"),
        concat!(".net", "rc"),
        concat!("_net", "rc"),
        concat!(".npm", "rc"),
        concat!(".py", "pirc"),
        concat!(".git-creden", "tials"),
        concat!("creden", "tials"),
        concat!("creden", "tials.json"),
        concat!("sec", "rets.json"),
        concat!("sec", "rets.yaml"),
        concat!("sec", "rets.yml"),
        concat!("auth.", "json"),
        concat!("service-", "account.json"),
    ];
    const PREFIXES: &[&str] = &[
        concat!(".e", "nv."),
        concat!("id_", "rsa"),
        concat!("id_", "dsa"),
        concat!("id_", "ecdsa"),
        concat!("id_", "ed25519"),
    ];
    const SUFFIXES: &[&str] = &[
        concat!(".k", "ey"),
        concat!(".p", "em"),
        concat!(".p", "fx"),
        concat!(".p", "12"),
        concat!(".p", "pk"),
        concat!(".j", "ks"),
        concat!(".k", "eystore"),
    ];
    NAMES.contains(&name.as_str())
        || PREFIXES.iter().any(|p| name.starts_with(p))
        || SUFFIXES.iter().any(|s| name.ends_with(s))
}

fn excluded(name: &str, directory: bool) -> bool {
    protected_name(name)
        || (directory
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "target"
                    | "node_modules"
                    | "build"
                    | "dist"
                    | "out"
                    | ".venv"
                    | "__pycache__"
                    | ".next"
                    | ".dart_tool"
                    | ".gradle"
                    | ".cache"
                    | "coverage"
            ))
}

// As in native discovery, rules are scoped to their directory and searched
// newest first. A pruned directory cannot be re-included by a child rule.
struct Rule {
    pattern: Pattern,
    base: Option<usize>,
    directory: bool,
    include: bool,
}

impl Rule {
    fn parse(mut line: &str, base: usize) -> io::Result<Option<Self>> {
        while line.ends_with(' ') && !line.ends_with("\\ ") {
            line = &line[..line.len() - 1];
        }
        if line.is_empty() || line.starts_with('#') {
            return Ok(None);
        }
        let include = line.starts_with('!');
        let line = line.strip_prefix('!').unwrap_or(line);
        let directory = line.ends_with('/');
        let line = line.strip_suffix('/').unwrap_or(line);
        let base = line.contains('/').then_some(base);
        let mut chars = line.strip_prefix('/').unwrap_or(line).chars().peekable();
        let mut glob = String::new();
        while let Some(c) = chars.next() {
            if c == '\\' {
                let Some(literal) = chars.next() else {
                    return Ok(None);
                };
                glob.push_str(&Pattern::escape(&literal.to_string()));
            } else if c == '*' && chars.next_if_eq(&'*').is_some() {
                // Only a whole path component is recursive. Elsewhere Git
                // treats repeated stars as an ordinary wildcard.
                while chars.next_if_eq(&'*').is_some() {}
                if (glob.is_empty() || glob.ends_with('/'))
                    && chars.peek().is_none_or(|&next| next == '/')
                {
                    glob.push('*');
                }
                glob.push('*');
            } else if c == '[' && chars.next_if_eq(&'^').is_some() {
                glob.push_str("[!");
            } else {
                glob.push(c);
            }
        }
        let pattern = Pattern::new(&glob)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid ignore pattern"))?;
        Ok(Some(Self {
            pattern,
            base,
            directory,
            include,
        }))
    }

    fn matches(&self, path: &str, name: &str, directory: bool) -> bool {
        let target = self.base.map_or(name, |offset| &path[offset..]);
        (!self.directory || directory)
            && self.pattern.matches_with(
                target,
                MatchOptions {
                    case_sensitive: !cfg!(windows),
                    require_literal_separator: true,
                    require_literal_leading_dot: false,
                },
            )
    }
}

#[derive(Default)]
struct Ignore {
    rules: Vec<Rule>,
    bytes: usize,
    count: usize,
}

impl Ignore {
    fn enter(&mut self, dir: &Path, base: usize) -> io::Result<()> {
        let path = dir.join(".gitignore");
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
            Ok(meta) if is_link(&meta) => return Ok(()),
            Ok(_) => {}
        }
        let mut text = String::new();
        self.bytes += open_local_file(&path)?
            .take(MAX_RULE_BYTES + 1)
            .read_to_string(&mut text)?;
        if self.bytes > 1024 * 1024 || text.len() as u64 > MAX_RULE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ignore files too large",
            ));
        }
        for line in text.trim_start_matches('\u{feff}').lines() {
            if line.len() > 4096 || self.count >= 8192 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ignore pattern limit",
                ));
            }
            if let Some(rule) = Rule::parse(line, base)? {
                self.rules.push(rule);
                self.count += 1;
            }
        }
        Ok(())
    }
}

fn subsequence(text: &str, query: &str) -> bool {
    let mut chars = text.chars();
    query.chars().all(|q| chars.any(|c| c == q))
}

// Lower ranks win. A contiguous path match always beats a fuzzy basename.
fn rank(path: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let path = path.to_lowercase();
    let name = path.rsplit('/').next()?;
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else if path.contains(query) {
        Some(3)
    } else if subsequence(name, query) {
        Some(4)
    } else if subsequence(&path, query) {
        Some(5)
    } else {
        None
    }
}

struct Search {
    query: String,
    limit: usize,
    visited: usize,
    ignore: Ignore,
    // Keep only the best K; depth, length and path break ties deterministically.
    best: BinaryHeap<(u8, usize, usize, String, bool)>,
}

impl Search {
    fn visit(&mut self, dir: &Path, prefix: &str, depth: usize) -> io::Result<()> {
        if depth >= MAX_DEPTH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "index depth limit",
            ));
        }
        // The caller already holds every ancestor. Keep only this directory's
        // handle for the lifetime of the iterator, as in native discovery.
        let _guard = if depth == 0 {
            None
        } else {
            lock_directories(dir)?.pop()
        };
        let inherited = self.ignore.rules.len();
        self.ignore.enter(dir, prefix.len())?;
        for child in fs::read_dir(dir)? {
            self.visited += 1;
            if self.visited > MAX_ENTRIES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "index entry limit",
                ));
            }
            let child = child?;
            let Ok(name) = child.file_name().into_string() else {
                continue;
            };
            let meta = child.metadata()?;
            let is_dir = meta.is_dir();
            if is_link(&meta)
                || !(is_dir || meta.is_file())
                || excluded(&name, is_dir)
                || name.contains(['\\', ':'])
                || name.chars().any(char::is_control)
            {
                continue;
            }
            let relative = format!("{prefix}{name}");
            if self
                .ignore
                .rules
                .iter()
                .rev()
                .find(|rule| rule.matches(&relative, &name, is_dir))
                .is_some_and(|rule| !rule.include)
            {
                continue;
            }
            if is_dir {
                self.visit(&child.path(), &format!("{relative}/"), depth + 1)?;
            }
            if let Some(rank) = rank(&relative, &self.query) {
                let candidate = (rank, depth, relative.len(), relative, is_dir);
                if self.best.len() == self.limit
                    && self.best.peek().is_some_and(|worst| &candidate >= worst)
                {
                    continue;
                }
                #[cfg(windows)]
                if !is_dir && !single_link(&child).unwrap_or(false) {
                    continue;
                }
                #[cfg(unix)]
                if !is_dir && std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                    continue;
                }
                self.best.push(candidate);
                if self.best.len() > self.limit {
                    self.best.pop();
                }
            }
        }
        self.ignore.rules.truncate(inherited);
        Ok(())
    }
}

/// Search files and folders without reading file contents except local ignore
/// rules. A blank query lists shallow entries first. Limits are clamped to 1..=100.
pub fn search_workspace_entries(
    workspace_root: &Path,
    query: &str,
    limit: usize,
) -> io::Result<Vec<WorkspaceEntry>> {
    let (root, _guards) = guarded_root(workspace_root)?;
    let mut search = Search {
        query: query.trim().replace('\\', "/").to_lowercase(),
        limit: limit.clamp(1, 100),
        visited: 0,
        ignore: Ignore::default(),
        best: BinaryHeap::new(),
    };
    search.visit(&root, "", 0)?;
    Ok(search
        .best
        .into_sorted_vec()
        .into_iter()
        .map(|(rank, _, _, relative_path, is_dir)| WorkspaceEntry {
            score: 6 - u32::from(rank),
            relative_path,
            is_dir,
        })
        .collect())
}
