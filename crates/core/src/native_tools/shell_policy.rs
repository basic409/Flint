//! The host's absolute PATH entries are the trust boundary for installed
//! tools. Project code is high risk, even for commands named "check" or "test".
use super::*;
use std::{env, ffi::OsString};

const TOOLS: &[&str] = &[
    "cargo", "rustc", "git", "npm", "pnpm", "yarn", "node", "python", "python3", "pytest",
    "flutter", "dart", "go", "cmake", "make", "rg", "where", "which",
];

// Keep the hard deny independent of the tool list, including when a tool
// accepts another command as an argument.
const FORBIDDEN: &[&str] = &[
    "sudo",
    "runas",
    "su",
    "doas",
    "format",
    "mkfs",
    "diskpart",
    "reg",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    "del",
    "erase",
    "rmdir",
    "rd",
    "rm",
    "dd",
    "sh",
    "bash",
    "dash",
    "zsh",
    "fish",
    "ksh",
    "cmd",
    "powershell",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "wsl",
    "env",
    "xargs",
];

const ENVIRONMENT: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "TEMP",
    "TMP",
    "TMPDIR",
    "SystemRoot",
    "COMSPEC",
    "LANG",
    "LC_ALL",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "CARGO_TARGET_DIR",
    "PUB_CACHE",
    "RUST_TEST_THREADS",
    "PATHEXT",
];

fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        concat!("to", "ken"),
        concat!("sec", "ret"),
        concat!("pass", "word"),
        concat!("pass", "wd"),
        concat!("creden", "tial"),
        concat!("au", "th"),
        concat!("be", "arer"),
        concat!("coo", "kie"),
        concat!("ke", "y"),
    ]
    .iter()
    .any(|part| lower.contains(part))
}

pub(super) fn redact(line: &str) -> String {
    // Avoid hiding routine diagnostics (e.g. "author" or "key") while
    // also covering environment assignments and token-bearing output.
    if line.to_ascii_lowercase().contains(concat!("to", "ken"))
        || line
            .split_once('=')
            .is_some_and(|(name, _)| sensitive(name))
    {
        "[redacted sensitive output]".to_owned()
    } else {
        crate::stop_hook::redact_line(line)
    }
}

fn search_dirs(root: &Path) -> Vec<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let mut dirs = Vec::new();
    for entry in env::split_paths(&path) {
        if !entry.is_absolute() {
            continue;
        }
        let Ok(dir) = fs::canonicalize(entry) else {
            continue;
        };
        if dir.is_dir() && !in_workspace(&dir, root) && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn in_workspace(path: &Path, root: &Path) -> bool {
    // Also compare directory identities on case-insensitive file systems.
    let depth = root.components().count();
    let prefix: PathBuf = path.components().take(depth).collect();
    path.starts_with(root) || same_file::is_same_file(root, prefix).unwrap_or(false)
}

pub(super) type Environment = Vec<(&'static str, OsString)>;

fn environment(dirs: &[PathBuf]) -> io::Result<Environment> {
    #[cfg(windows)]
    let dirs: Vec<_> = dirs
        .iter()
        .filter_map(|dir| simplify_drive_path(dir))
        .collect();
    let path = env::join_paths(dirs).map_err(|_| io::Error::other("invalid tool search path"))?;
    let mut result = vec![("PATH", path)];
    // Query only named entries. Never enumerate or log the parent environment.
    for &name in ENVIRONMENT {
        if !sensitive(name)
            && let Some(value) = env::var_os(name)
        {
            result.push((name, value));
        }
    }
    Ok(result)
}

fn forbidden(value: &str) -> bool {
    let leaf = value.rsplit(['/', '\\']).next().unwrap_or_default();
    let stem = leaf.split('.').next().unwrap_or_default();
    FORBIDDEN.iter().any(|name| name.eq_ignore_ascii_case(stem))
}

fn tool_name(program: &str) -> Option<&'static str> {
    if forbidden(program) {
        return None;
    }
    #[cfg(windows)]
    let name = {
        let (name, extension) = program.split_once('.').unwrap_or((program, "exe"));
        if !matches!(
            extension.to_ascii_lowercase().as_str(),
            "exe" | "cmd" | "bat"
        ) {
            return None;
        }
        name.to_ascii_lowercase()
    };
    #[cfg(unix)]
    let name = program;
    TOOLS.iter().copied().find(|tool| *tool == name)
}

fn matches_image(tool: &str, image: &Path) -> bool {
    let Some(leaf) = image.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    #[cfg(windows)]
    {
        tool_name(leaf) == Some(tool)
    }
    #[cfg(unix)]
    {
        // Common package-manager links resolve to versioned binaries, scripts
        // or rustup's multicall proxy. Never follow a link to a shell.
        leaf == tool
            || matches!(
                (tool, leaf),
                ("cargo" | "rustc", "rustup")
                    | ("which", "which.debianutils")
                    | ("node", "nodejs")
                    | ("npm", "npm-cli.js")
                    | ("pnpm", "pnpm.cjs")
                    | ("yarn", "yarn.js")
            )
            || matches!(tool, "python" | "python3" | "pytest")
                && leaf
                    .strip_prefix(tool)
                    .is_some_and(|suffix| suffix.chars().all(|c| c.is_ascii_digit() || c == '.'))
    }
}

fn resolve(tool: &str, program: &str, dirs: &[PathBuf], root: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    if tool == "where" {
        // Backward-compatible WHERE queries never consult PATH for the image.
        if program.contains('.') && !program.eq_ignore_ascii_case("where.exe") {
            return None;
        }
        return fs::canonicalize(r"\\?\GLOBALROOT\SystemRoot\System32\where.exe").ok();
    }
    #[cfg(windows)]
    let candidates = if program.contains('.') {
        vec![OsString::from(program)]
    } else {
        ["exe", "cmd", "bat"]
            .map(|ext| OsString::from(format!("{program}.{ext}")))
            .into()
    };
    #[cfg(unix)]
    let candidates = [OsString::from(program)];
    for dir in dirs {
        for candidate in &candidates {
            let Ok(image) = fs::canonicalize(dir.join(candidate)) else {
                continue;
            };
            if !image.is_file() || in_workspace(&image, root) || !matches_image(tool, &image) {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if image.metadata().ok()?.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return Some(image);
        }
    }
    None
}

#[cfg(windows)]
fn batch_safe(image: &Path, args: &[String]) -> bool {
    // Rust starts .cmd/.bat through the system command processor. Constrain
    // both tokens and path so expansion or a second parse cannot add syntax.
    image
        .to_str()
        .is_some_and(|s| !s.contains(['%', '!', '^', '&', '|', '<', '>', '"', '\r', '\n']))
        && args.iter().all(|arg| {
            !arg.is_empty()
                && arg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./@=+,".contains(&b))
        })
}

// Accept development workflows, not arbitrary command runners, inline
// interpreters, config overrides or shell-enabled helper switches.
fn allowed_form(tool: &str, args: &[String]) -> bool {
    let first = args.first().map(String::as_str).unwrap_or_default();
    if tool == "where" {
        return cfg!(windows)
            && args.len() == 1
            && matches!(
                first,
                "/?" | ".:Cargo.toml" | ".:README.md" | ".:pubspec.yaml"
            );
    }
    if tool == "which" {
        return args.len() == 1 && tool_name(first).is_some();
    }
    if args.len() == 1 && matches!(first, "--version" | "-V" | "--help" | "-h") {
        return true;
    }
    let has_option = |names: &[&str]| {
        args.iter().any(|arg| {
            names.iter().any(|name| {
                arg == name
                    || arg
                        .strip_prefix(name)
                        .is_some_and(|tail| tail.starts_with('='))
            })
        })
    };
    match tool {
        "python" | "python3" => {
            (first == "-m"
                && matches!(args.get(1).map(String::as_str), Some("pytest" | "unittest")))
                || (!first.starts_with('-') && first.ends_with(".py"))
        }
        "node" => {
            !first.starts_with('-')
                && matches!(
                    Path::new(first).extension().and_then(|ext| ext.to_str()),
                    Some("js" | "mjs" | "cjs")
                )
        }
        "git" => {
            matches!(
                first,
                "status"
                    | "diff"
                    | "log"
                    | "show"
                    | "rev-parse"
                    | "ls-files"
                    | "ls-tree"
                    | "grep"
                    | "describe"
                    | "shortlog"
                    | "blame"
            ) && !has_option(&[
                "--ext-diff",
                "--textconv",
                "--open-files-in-pager",
                "--output",
                "--exec-path",
                "--config-env",
            ]) && !args.iter().any(|arg| arg.starts_with("-O"))
        }
        "cargo" => {
            matches!(
                first,
                "build"
                    | "check"
                    | "test"
                    | "clippy"
                    | "fmt"
                    | "run"
                    | "doc"
                    | "metadata"
                    | "tree"
                    | "bench"
                    | "version"
                    | "help"
            ) && !has_option(&["--config"])
        }
        "npm" | "pnpm" | "yarn" => {
            matches!(
                first,
                "run" | "run-script" | "test" | "build" | "lint" | "install" | "ci" | "list"
            ) && !has_option(&[
                "--script-shell",
                "--shell",
                "--call",
                "--userconfig",
                "--globalconfig",
            ])
        }
        "cmake" => !args
            .iter()
            .any(|arg| arg.starts_with("-E") || arg.starts_with("-P")),
        "make" => !args
            .iter()
            .any(|arg| arg.starts_with("--eval") || arg.contains('=')),
        "rg" => !has_option(&["--pre", "--hostname-bin", "--hyperlink-format"]),
        "go" => {
            matches!(
                first,
                "version" | "build" | "test" | "fmt" | "vet" | "list" | "run"
            ) && !has_option(&["-exec", "-toolexec", "--exec", "--toolexec"])
        }
        "dart" | "flutter" => matches!(
            first,
            "analyze" | "test" | "build" | "format" | "pub" | "run" | "doctor"
        ),
        "rustc" | "pytest" => true,
        _ => false,
    }
}

fn safe_argument(tools: &NativeTools, cwd: &Path, arg: &str) -> Result<bool, NativeToolError> {
    // Check both positional paths and option values before using the native
    // component guard. Reject ambiguous attached paths and response files.
    if arg.is_empty()
        || redact(arg) != arg
        || arg.trim() != arg
        || arg.chars().any(char::is_control)
        || arg.contains([
            ':', '"', '\'', '|', '&', ';', '<', '>', '$', '\x60', '%', '^', '!', '~',
        ])
        || arg.contains("..")
        || matches!(
            arg.to_ascii_lowercase().as_str(),
            "-c" | "/c" | "-command" | "--command"
        )
    {
        return Ok(false);
    }
    let value = match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with('-') && !flag.contains(['/', '\\']) => value,
        Some(_) => return Ok(false),
        None if arg.starts_with('-') && arg.contains(['/', '\\']) => return Ok(false),
        None => arg,
    };
    if value.starts_with(['/', '\\', '@']) || value.contains('=') || forbidden(value) {
        return Ok(false);
    }
    if matches!(value, "." | "./" | "" | "--") {
        return Ok(true);
    }
    let path = Path::new(value.trim_end_matches(['/', '\\']));
    let local = cwd
        .strip_prefix(&tools.workspace_root)
        .map_err(|_| NativeToolError::TargetChanged)?;
    let target = tools.checked_workspace_path(&local.join(path))?;
    // Check each existing prefix; a dangling link or junction is not a
    // missing output directory. Reject hard-linked leaves too.
    let mut part = cwd.to_owned();
    for component in target
        .strip_prefix(cwd)
        .map_err(|_| NativeToolError::TargetChanged)?
        .components()
    {
        part.push(component);
        match fs::symlink_metadata(&part) {
            Ok(meta) if is_link(&meta) => return Ok(false),
            Ok(meta) if meta.is_file() && part == target => {
                tools.open_verified_read(&part)?;
            }
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

pub(super) struct Invocation {
    pub(super) command: Command,
    pub(super) environment: Environment,
    pub(super) image: PathBuf,
    executable: File,
    marker: Option<File>,
    _directories: Vec<File>,
}

impl Invocation {
    pub(super) fn identity(&self) -> io::Result<blake3::Hasher> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"workspace-command-v2\0");
        hash.update(&file_identity(&self.executable)?);
        let metadata = self.executable.metadata()?;
        hash.update(&metadata.len().to_le_bytes());
        if let Ok(time) = metadata.modified()?.duration_since(std::time::UNIX_EPOCH) {
            hash.update(&time.as_nanos().to_le_bytes());
        }
        if let Some(file) = &self.marker {
            hash.update(&file_identity(file)?);
        }
        // Bind the filtered environment without persisting its values.
        for (name, value) in &self.environment {
            hash.update(name.as_bytes()).update(&[0]);
            hash.update(value.as_encoded_bytes()).update(&[0]);
        }
        Ok(hash)
    }

    pub(super) fn verify(&self, cwd: &Path) -> Result<(), NativeToolError> {
        if fs::canonicalize(cwd)? != cwd
            || fs::canonicalize(&self.image)? != self.image
            || !same_file_path(&self.image, &self.executable)?
        {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(())
    }
}

pub(super) fn prepare(
    tools: &NativeTools,
    cwd: &Path,
    program: &str,
    args: &[String],
) -> Result<Option<Invocation>, NativeToolError> {
    let Some(tool) = tool_name(program) else {
        return Ok(None);
    };
    if !allowed_form(tool, args) {
        return Ok(None);
    }
    let mut marker = None;
    if tool == "where" {
        // Preserve the fixed WHERE marker check and pin existing files.
        if let Some(name) = args[0].strip_prefix(".:") {
            match tools.open_verified_read(&cwd.join(name)) {
                Ok(file) => marker = Some(file),
                Err(NativeToolError::Io(e)) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
    } else {
        for arg in args {
            if !safe_argument(tools, cwd, arg)? {
                return Ok(None);
            }
        }
    }
    let dirs = search_dirs(&tools.workspace_root);
    let Some(image) = resolve(tool, program, &dirs, &tools.workspace_root) else {
        return Ok(None);
    };
    #[cfg(windows)]
    let path = {
        let Some(path) = simplify_drive_path(&image) else {
            return Ok(None);
        };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && !batch_safe(&path, args)
        {
            return Ok(None);
        }
        path
    };
    #[cfg(unix)]
    let path = &image;
    let mut command = Command::new(path);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.arg0(tool);
    }
    command.args(args);
    let directories = lock_parent(&image)?;
    let executable = open_regular(File::options().read(true), &image)?;
    Ok(Some(Invocation {
        command,
        environment: environment(&dirs)?,
        image,
        executable,
        marker,
        _directories: directories,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_names_are_rejected_even_if_the_whitelist_grows() {
        for name in [
            concat!("API_", "K", "EY"),
            concat!("BUILD_TO", "KEN"),
            concat!("test_Pass", "Word"),
            concat!("My_Sec", "ret"),
            concat!("HTTP_Au", "th"),
            concat!("Test_Creden", "tial"),
        ] {
            assert!(sensitive(name));
        }
        assert!(ENVIRONMENT.iter().all(|name| !sensitive(name)));
    }

    #[cfg(unix)]
    #[test]
    fn executable_bit_and_resolved_tool_name_are_required() -> io::Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempfile::tempdir()?;
        let dir = fs::canonicalize(temp.path())?;
        let work = dir.join("workspace");
        fs::create_dir(&work)?;
        let candidate = dir.join("git");
        let resolve_git = || resolve("git", "git", std::slice::from_ref(&dir), &work);
        fs::write(&candidate, b"fixture")?;
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o600))?;
        assert!(resolve_git().is_none());
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700))?;
        assert_eq!(resolve_git().as_ref(), Some(&candidate));
        fs::rename(&candidate, work.join("git"))?;
        symlink(work.join("git"), &candidate)?;
        assert!(resolve_git().is_none());
        fs::remove_file(&candidate)?;
        symlink("/bin/sh", &candidate)?;
        assert!(resolve_git().is_none());
        Ok(())
    }
}
