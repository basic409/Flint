//! User-managed CLI profiles. No shells, command interpolation or login IO.
use super::*;
use flint_core::PinnedCli;
use flint_protocol::{CliEngineKind as Kind, CliEngineProfile, DetectedCliEngine, Workspace};

const KNOWN: [(Kind, &str, &str); 4] = [
    (Kind::Codex, "Codex", "codex"),
    (Kind::ClaudeCode, "Claude Code", "claude"),
    (Kind::Antigravity, "Gemini CLI", "gemini"),
    (Kind::Antigravity, "Antigravity", "antigravity"),
];

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        collections::HashSet,
        env, fs,
        io::{Read, Seek, SeekFrom},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };

    pub(super) const MAX_NPM_DIRS: usize = 256;
    const MAX_NPM_DEPTH: usize = 5; // Relative to node_modules/<scope>.

    // Guard the original path before canonicalization can hide a junction or
    // symlink. PinnedCli independently locks and hashes the resolved image.
    pub(super) fn canonical_exe(path: &Path) -> Option<PathBuf> {
        if !path.extension()?.eq_ignore_ascii_case("exe") {
            return None;
        }
        let _parents = flint_core::lock_directories(path.parent()?).ok()?;
        let mut file = fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        // A failed --version is allowed for native programs. Check both
        // signatures so a renamed script cannot use that fallback.
        let mut dos = [0; 64];
        file.read_exact(&mut dos).ok()?;
        if &dos[..2] != b"MZ" {
            return None;
        }
        let offset = u32::from_le_bytes(dos[60..].try_into().ok()?);
        if offset < 64 {
            return None;
        }
        file.seek(SeekFrom::Start(offset.into())).ok()?;
        let mut signature = [0; 4];
        file.read_exact(&mut signature).ok()?;
        if &signature != b"PE\0\0" {
            return None;
        }
        path.canonicalize().ok()
    }

    pub(super) fn directories(path: &std::ffi::OsStr, stem: &str) -> Vec<PathBuf> {
        let mut dirs: Vec<_> = env::split_paths(path).take(256).collect();
        for (variable, suffix) in [
            ("APPDATA", "npm".into()),
            ("LOCALAPPDATA", Path::new("Programs").join(stem)),
            ("USERPROFILE", ".local/bin".into()),
            ("USERPROFILE", ".cargo/bin".into()),
            ("USERPROFILE", "scoop/shims".into()),
            (
                "USERPROFILE",
                Path::new("scoop/apps").join(stem).join("current"),
            ),
        ] {
            if let Some(base) = env::var_os(variable) {
                dirs.push(PathBuf::from(base).join(suffix));
            }
        }
        let mut seen = HashSet::new();
        dirs.retain(|dir| {
            dir.is_absolute()
                && workspace::local(dir)
                && seen.insert(PathBuf::from(
                    dunce::simplified(dir).to_string_lossy().to_uppercase(),
                ))
        });
        dirs
    }

    // npm can nest the native dependency inside @openai/codex. Construct
    // its vendor path directly so the directory walk stays at five levels.
    fn nested_codex_vendor(scope: &Path) -> Option<PathBuf> {
        let (platform, target) = match env::consts::ARCH {
            "x86_64" => ("x64", "x86_64"),
            "aarch64" => ("arm64", "aarch64"),
            "x86" => ("ia32", "i686"),
            _ => return None,
        };
        Some(scope.join("codex/node_modules/@openai").join(format!(
            "codex-win32-{platform}/vendor/{target}-pc-windows-msvc"
        )))
    }

    pub(super) fn npm(
        dirs: &[PathBuf],
        stem: &str,
        remaining: &mut usize,
        stopped: &impl Fn() -> bool,
        resolve: impl Fn(&Path) -> Option<PathBuf>,
    ) -> Option<PathBuf> {
        let scope = match stem {
            "codex" => "@openai",
            "claude" => "@anthropic-ai",
            "gemini" => "@google",
            _ => return None,
        };
        let exe = format!("{stem}.exe");
        let prefix = format!("{stem}-");
        let mut fallback = None;
        for base in dirs {
            let root = base.join("node_modules").join(scope);
            let mut queue = VecDeque::from([(root, 0, false)]);
            while let Some((dir, depth, preferred)) = queue.pop_front() {
                if *remaining == 0 || stopped() {
                    return fallback;
                }
                // Recheck every queued path under guards before reading it.
                let Ok(_guards) = flint_core::lock_directories(&dir) else {
                    continue;
                };
                *remaining -= 1;
                if depth == 0
                    && stem == "codex"
                    && let Some(vendor) = nested_codex_vendor(&dir)
                {
                    for bin in ["bin", "codex"] {
                        if stopped() {
                            return fallback;
                        }
                        if let Some(path) = resolve(&vendor.join(bin).join(&exe)) {
                            return Some(path);
                        }
                    }
                }
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                // Bound even a directory containing only unrelated files.
                for entry in entries.take(256).flatten() {
                    if stopped() {
                        return fallback;
                    }
                    let Ok(meta) = entry.metadata() else {
                        continue;
                    };
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if meta.is_file()
                        && name == exe
                        && let Some(path) = resolve(&entry.path())
                    {
                        if preferred {
                            return Some(path);
                        }
                        fallback.get_or_insert(path);
                    }
                    if !meta.is_dir()
                        || depth == MAX_NPM_DEPTH
                        || queue.len() >= *remaining
                        || (dir.ends_with(scope) && name != stem && !name.starts_with(&prefix))
                        || (dir.ends_with("node_modules") && name != scope)
                    {
                        continue;
                    }
                    // Platform packages use win32-x64 / win32-arm64, while
                    // vendor directories use Rust target triples.
                    let matches_cpu = name.split('-').find_map(|part| match part {
                        "x86_64" | "x64" => Some(cfg!(target_arch = "x86_64")),
                        "aarch64" | "arm64" => Some(cfg!(target_arch = "aarch64")),
                        "i686" | "ia32" => Some(cfg!(target_arch = "x86")),
                        _ => None,
                    });
                    if matches_cpu == Some(false) {
                        continue;
                    }
                    queue.push_back((
                        entry.path(),
                        depth + 1,
                        preferred || matches_cpu == Some(true),
                    ));
                }
            }
        }
        fallback
    }
}

fn resolve(path: &Path, store: &Path, workspaces: &[Workspace]) -> Option<PathBuf> {
    if !path.is_absolute() || !workspace::local(path) {
        return None;
    }
    #[cfg(windows)]
    let path = windows::canonical_exe(path)?;
    #[cfg(not(windows))]
    let path = {
        if !path.is_file() {
            return None;
        }
        path.canonicalize().ok()?
    };
    let dir = path.parent()?;
    if !workspace::local(&path)
        || !safe(path.to_str()?, 2048)
        || crate::worktree::overlaps(dir, store)
        || crate::worktree::overlaps_pool(store, dir)
        || workspaces
            .iter()
            .any(|w| crate::worktree::overlaps(dir, Path::new(&w.root_path)))
    {
        return None;
    }
    let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
    if matches!(
        stem.as_str(),
        "sh" | "bash"
            | "dash"
            | "zsh"
            | "fish"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "wscript"
            | "cscript"
            | "node"
            | "ruby"
            | "perl"
            | "env"
            | "python"
            | "python3"
    ) {
        return None;
    }
    Some(path)
}

pub(super) fn probe(owner: &ExecutionWorker, cancelled: impl Fn() -> bool) -> Result<DesktopReply> {
    use std::sync::atomic::{AtomicBool, Ordering};

    let start = Instant::now();
    // Leave time to reap children before the five-second history IPC timeout.
    // Discovery and pinning must respect the same wall-clock deadline.
    let deadline = start + Duration::from_secs(4);
    let stopped = || cancelled() || Instant::now() >= deadline;
    let workspaces = owner.history.workspaces().map_err(unavailable)?;
    let store = &owner.store;
    let path = std::env::var_os("PATH").unwrap_or_default();
    #[cfg(windows)]
    let mut remaining_dirs = windows::MAX_NPM_DIRS;
    let candidates = KNOWN.map(|(_, _, stem)| {
        if stopped() {
            return None;
        }
        let file = format!("{stem}{}", std::env::consts::EXE_SUFFIX);
        let candidate = |path: &Path| {
            resolve(path, store, &workspaces)
                .filter(|p| p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(stem)))
        };
        #[cfg(windows)]
        let dirs = windows::directories(&path, stem);
        #[cfg(not(windows))]
        let dirs: Vec<_> = std::env::split_paths(&path).take(256).collect();
        // Prefer a directly installed executable anywhere on the search path.
        if let Some(program) = dirs
            .iter()
            .take_while(|_| !stopped())
            .find_map(|dir| candidate(&dir.join(&file)))
        {
            return Some(program);
        }
        #[cfg(windows)]
        return windows::npm(&dirs, stem, &mut remaining_dirs, &stopped, candidate);
        #[cfg(not(windows))]
        None
    });
    let mut engines = KNOWN.map(|(kind, name, _)| DetectedCliEngine {
        kind,
        name: name.into(),
        available: false,
        program_path: None,
        version_hint: None,
    });
    // Charge discovery once, then split the remaining eight-second work
    // budget among concurrent version checks for installed programs only.
    let count = candidates.iter().flatten().count() as u32;
    let now = Instant::now();
    let remaining = Duration::from_secs(8).saturating_sub(now - start);
    let until = (now + remaining / count.max(1)).min(deadline);
    if count != 0 && !stopped() && now < until {
        let stop = AtomicBool::new(false);
        let abort = || stop.load(Ordering::Relaxed) || Instant::now() >= until;
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for (engine, path) in engines.iter_mut().zip(candidates) {
                let Some(path) = path else { continue };
                if stopped() {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                let job = std::thread::Builder::new().spawn_scoped(scope, move || {
                    if let Ok(version) = PinnedCli::probe_profile(store, &path, until, abort) {
                        engine.version_hint = version;
                        engine.program_path = dunce::simplified(&path).to_str().map(str::to_owned);
                        engine.available = engine.program_path.is_some();
                    }
                });
                if let Ok(job) = job {
                    jobs.push(job);
                }
            }
            // The caller's cancellation callback is local to the history worker.
            while jobs.iter().any(|job| !job.is_finished()) {
                if stopped() || Instant::now() >= until {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
    }
    Ok(DesktopReply::DetectedCliEngines {
        engines: engines.into(),
    })
}

fn safe(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        && redact(value, &[]) == value
}

fn arguments(profile: &CliEngineProfile) -> Result<Vec<String>> {
    // Fixed, non-interactive modes. The prompt is delivered on stdin only.
    let flags: &[&str] = match profile.kind {
        Kind::Codex => &[
            "exec",
            "--json",
            "--sandbox",
            "read-only",
            "--ephemeral",
            "--skip-git-repo-check",
            "-",
        ],
        Kind::ClaudeCode => &[
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "Read",
            "--permission-mode",
            "plan",
            "--no-session-persistence",
        ],
        Kind::Antigravity => &["--output-format", "stream-json", "--approval-mode", "plan"],
        Kind::Custom => {
            if profile.args.len() > 16
                || profile.args.iter().any(|s| {
                    !safe(s, 64)
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                        || [
                            "token",
                            "auth",
                            "key",
                            "password",
                            "secret",
                            "login",
                            "unsafe",
                            "bypass",
                            "yolo",
                            "full-auto",
                        ]
                        .iter()
                        .any(|k| s.to_ascii_lowercase().contains(k))
                })
            {
                return Err(rejected("自定义参数只允许非敏感的固定选项或名称"));
            }
            return Ok(profile.args.clone());
        }
    };
    let args: Vec<_> = flags.iter().map(|s| (*s).to_owned()).collect();
    if !profile.args.is_empty() && profile.args != args {
        return Err(rejected("内置 CLI 不支持覆盖启动参数"));
    }
    Ok(args)
}

pub(super) fn save(owner: &ExecutionWorker, mut profile: CliEngineProfile) -> Result<DesktopReply> {
    let db = &owner.history;
    let previous = db.cli_engine(&profile.id).map_err(unavailable)?;
    if !safe(&profile.id, 64)
        || !profile
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        || !safe(&profile.name, 80)
        || !safe(&profile.program, 2048)
        || profile
            .detected_version
            .as_ref()
            .is_some_and(|s| !safe(s, 32) || !PinnedCli::valid_version_hint(s))
        || (previous.is_none()
            && db
                .desktop_settings()
                .map_err(unavailable)?
                .cli_engines
                .len()
                >= 32)
    {
        return Err(rejected("CLI 配置无效或数量已达上限"));
    }
    profile.args = arguments(&profile)?;
    let digest = if let Some((old, digest)) = previous.filter(|(old, _)| {
        !profile.enabled
            && old.program == profile.program
            && old.kind == profile.kind
            && old.args == profile.args
    }) {
        profile = old;
        profile.enabled = false;
        digest
    } else {
        let path = resolve(
            Path::new(&profile.program),
            &owner.store,
            &db.workspaces().map_err(unavailable)?,
        )
        .ok_or_else(|| rejected("请使用位于工作区外的本机可执行文件绝对路径"))?;
        if profile.kind != Kind::Custom
            && !KNOWN.iter().any(|(kind, _, stem)| {
                *kind == profile.kind
                    && path
                        .file_stem()
                        .is_some_and(|s| s.eq_ignore_ascii_case(stem))
            })
        {
            return Err(rejected("程序与所选 CLI 类型不匹配"));
        }
        profile.program = dunce::simplified(&path)
            .to_str()
            .ok_or_else(|| rejected("无效程序路径"))?
            .to_owned();
        PinnedCli::inspect_profile(&owner.store, &path, Instant::now() + Duration::from_secs(4))
            .map_err(|_| rejected("无法核验 CLI 程序，请检查文件与执行权限"))?
    };
    profile.verified_digest_short =
        Some(blake3::Hash::from_bytes(digest).to_hex()[..12].to_owned());
    db.save_cli_engine(&profile, digest).map_err(unavailable)?;
    Ok(DesktopReply::Settings {
        settings: db.desktop_settings().map_err(unavailable)?,
    })
}

pub(super) fn driver(owner: &ExecutionWorker, id: &str) -> Result<Profile> {
    let db = &owner.history;
    let (mut profile, digest) = db
        .cli_engine(id)
        .map_err(unavailable)?
        .filter(|(p, _)| p.enabled)
        .ok_or_else(|| rejected("CLI 已停用或删除"))?;
    let path = Path::new(&profile.program);
    let canonical = resolve(path, &owner.store, &db.workspaces().map_err(unavailable)?)
        .ok_or_else(|| rejected("本地 CLI 不可用，请重新配置"))?;
    if dunce::simplified(&canonical) != path || arguments(&profile)? != profile.args {
        return Err(rejected("CLI 路径或参数已变化，请重新配置"));
    }
    profile.program = canonical
        .to_str()
        .ok_or_else(|| rejected("无效程序路径"))?
        .into();
    Ok(Profile { profile, digest })
}
