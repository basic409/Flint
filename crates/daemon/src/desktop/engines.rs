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

fn resolve(path: &Path, store: &Path, workspaces: &[Workspace]) -> Option<PathBuf> {
    if !path.is_absolute() || !workspace::local(path) || !path.is_file() {
        return None;
    }
    let path = path.canonicalize().ok()?;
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
    let workspaces = owner.history.workspaces().map_err(unavailable)?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Share the IPC budget across providers, reserving time for later
    // candidates even if an earlier program hangs on --version.
    let deadline = Instant::now() + Duration::from_secs(3);
    let candidates = KNOWN.map(|(kind, name, stem)| {
        let file = format!("{stem}{}", std::env::consts::EXE_SUFFIX);
        let program = std::env::split_paths(&path)
            .take(256)
            .take_while(|_| !cancelled() && Instant::now() < deadline)
            .find_map(|dir| resolve(&dir.join(&file), &owner.store, &workspaces))
            .filter(|p| p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(stem)));
        (kind, name, program)
    });
    let mut remaining = candidates.iter().filter(|(_, _, p)| p.is_some()).count() as u32;
    let mut engines = Vec::new();
    for (kind, name, candidate) in candidates {
        let mut version_hint = None;
        let program_path = candidate.and_then(|path| {
            let now = Instant::now();
            let until = now + deadline.saturating_duration_since(now) / remaining;
            remaining -= 1;
            version_hint = PinnedCli::probe_profile(&owner.store, &path, until, &cancelled).ok()?;
            dunce::simplified(&path).to_str().map(str::to_owned)
        });
        engines.push(DetectedCliEngine {
            kind,
            name: name.into(),
            available: program_path.is_some(),
            program_path,
            version_hint,
        });
    }
    Ok(DesktopReply::DetectedCliEngines { engines })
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
            .is_some_and(|s| !safe(s, 32) || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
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

pub(super) fn driver(owner: &ExecutionWorker, id: &str) -> Result<Engine> {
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
    Ok(Engine::Profile { profile, digest })
}
