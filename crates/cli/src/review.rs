//! Git and MCP proposals are bound to one connection and one decision.
use super::{Action, Command, LocalIpcError, Reply, Result, display, normalized_path, positive};
use flint_protocol::{GitCommit, McpServer, MergeFile, PruneCandidate, PruneStatus, WorktreeStats};
use std::{
    collections::HashSet,
    io::Write,
    path::Path,
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

fn operand(value: &str) -> Option<String> {
    (!value.trim().is_empty() && !value.starts_with('-') && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn session_id(value: &str) -> Option<String> {
    super::sessions::chat_number(value)?;
    Some(value.into())
}

pub(super) fn valid_turn_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

fn turn_id(value: &str) -> Option<String> {
    (valid_turn_id(value) && !value.starts_with('-')).then(|| value.into())
}

// Match the owner's supported ref syntax. Only the owner checks repository state.
pub(super) fn branch_name(value: &str) -> Option<String> {
    if value.len() > 200
        || value.eq_ignore_ascii_case("HEAD")
        || value.to_ascii_lowercase().starts_with("flint/")
        || value.contains("..")
        || value.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || part.ends_with('.')
                || part.ends_with(".lock")
        })
        || !value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '_' | '.' | '-'))
    {
        return None;
    }
    operand(value)
}

fn remote_name(value: &str) -> Option<String> {
    if value.len() > 128
        || value == "."
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || display::sensitive(value)
    {
        return None;
    }
    operand(value)
}

fn mcp_id(value: &str) -> Option<String> {
    if value.len() > 20
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    operand(value)
}

fn register(id: &str, program: &str, mut options: &[&str]) -> Option<Command> {
    if program.len() > 4096 || !local_path(program) {
        return None;
    }
    let mut server = McpServer {
        id: mcp_id(id)?,
        program: operand(program)?,
        workspace_id: None,
        arguments: Vec::new(),
        read_only: false,
        endpoint: None,
    };
    while !options.is_empty() {
        match options {
            ["--workspace", id, rest @ ..] if server.workspace_id.is_none() => {
                server.workspace_id = Some(positive(id)?);
                options = rest;
            }
            ["--read-only", rest @ ..] if !server.read_only => {
                server.read_only = true;
                options = rest;
            }
            ["--arg", arg, rest @ ..] if server.arguments.len() < 32 => {
                // Permit program switches, but never consume a CLI decision as a value.
                if arg.is_empty()
                    || arg.len() > 256
                    || matches!(
                        *arg,
                        ".." | "--approve" | "--deny" | "--arg" | "--workspace" | "--read-only"
                    )
                    || !arg
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    || display::sensitive(arg)
                    || arg.to_ascii_lowercase().contains(concat!("tok", "en"))
                {
                    return None;
                }
                server.arguments.push((*arg).into());
                options = rest;
            }
            _ => return None,
        }
    }
    Some(Command::RegisterMcp { server })
}

pub(super) fn parse<'a>(args: &[&'a str]) -> Option<Action<'a>> {
    match args {
        ["git", "branches", id] => {
            return Some(Action::Catalog(Command::GitBranches {
                workspace_id: positive(id)?,
            }));
        }
        ["git", "remotes", id] => {
            return Some(Action::Catalog(Command::GitRemotes {
                workspace_id: positive(id)?,
            }));
        }
        ["git", "summary", session, turn] => {
            return Some(Action::Catalog(Command::WorktreeSummary {
                session_id: session_id(session)?,
                turn_id: turn_id(turn)?,
            }));
        }
        ["mcp", "list"] => return Some(Action::Catalog(Command::McpServers {})),
        ["mcp", "remove", id, "--confirm"] => {
            return Some(Action::Manage(Command::RemoveMcp { id: mcp_id(id)? }));
        }
        _ => {}
    }
    let (args, approve) = match args {
        [args @ .., "--approve"] => (args, true),
        [args @ .., "--deny"] => (args, false),
        _ => (args, false),
    };
    let proposal = match args {
        ["git", "switch", id, branch] | ["git", "switch", id, branch, "--create"] => {
            Command::GitSwitchBranch {
                workspace_id: positive(id)?,
                branch: branch_name(branch)?,
                create: args.len() == 5,
            }
        }
        ["git", "commit", session, turn, "--message", message]
            if !message.trim().is_empty()
                && message.len() <= 4096
                && !message.starts_with('-')
                && !message.chars().any(|c| c.is_control() && c != '\n') =>
        {
            Command::WorktreeCommit {
                session_id: session_id(session)?,
                turn_id: turn_id(turn)?,
                message: (*message).into(),
            }
        }
        ["git", "merge", session, turn, target] => Command::WorktreeMerge {
            session_id: session_id(session)?,
            turn_id: turn_id(turn)?,
            target_branch: branch_name(target)?,
        },
        ["git", "discard", session, turn, "--confirm"] => Command::WorktreeDiscard {
            session_id: session_id(session)?,
            turn_id: turn_id(turn)?,
            confirm: true,
        },
        ["git", "push", id, remote, source, target] => Command::GitPush {
            workspace_id: positive(id)?,
            remote: remote_name(remote)?,
            source_branch: branch_name(source)?,
            target_branch: branch_name(target)?,
        },
        ["mcp", "register", id, program, options @ ..] => register(id, program, options)?,
        _ => return None,
    };
    Some(Action::Review { proposal, approve })
}

fn local_path(value: &str) -> bool {
    use std::path::Component;
    let path = Path::new(value);
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    path.is_absolute()
        && path.file_name().is_some()
        && !path.components().any(|c| c == Component::ParentDir)
}

// The owner discloses a normalized network address, never the transport's
// account, local path or query. This check requires no DNS or filesystem IO.
fn destination(target: &str) -> bool {
    let Some((host, path)) = target
        .strip_prefix("https://")
        .or_else(|| target.strip_prefix("ssh://"))
        .and_then(|s| s.split_once('/'))
    else {
        return false;
    };
    let domain = match host.split_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => name,
        Some(_) => return false,
        None => host,
    };
    let component = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    component(domain)
        && !domain.starts_with(['.', '-'])
        && !domain.contains("..")
        && path.split('/').all(component)
}

pub(super) fn object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

enum Preview<'a> {
    None,
    Prune(&'a PruneCandidate),
    Merge {
        root: &'a str,
        branch: &'a str,
        stats: &'a WorktreeStats,
        files: &'a [MergeFile],
    },
}

fn matches_git(
    proposal: &Command,
    operation: &str,
    target: &str,
    args: &[String],
    commits: &[GitCommit],
    preview: Preview<'_>,
) -> bool {
    if (!matches!(proposal, Command::GitPush { .. }) && !local_path(target))
        || commits
            .iter()
            .any(|c| !object_id(&c.hash) || c.subject.chars().any(char::is_control))
    {
        return false;
    }
    let first = commits.first().map(|c| c.hash.as_str());
    let paths_valid = |paths: &[String]| {
        paths.iter().all(|p| {
            !p.trim().is_empty()
                && !p.chars().any(char::is_control)
                && Path::new(p)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && !p.split(['/', '\\']).any(|part| matches!(part, "." | ".."))
        })
    };
    match (proposal, operation, args) {
        (Command::GitSwitchBranch { branch, create, .. }, "git_switch", [from, base, to, head]) => {
            commits.is_empty()
                && branch == to
                && !from.trim().is_empty()
                && object_id(base)
                && object_id(head)
                && (!create || base == head)
        }
        (
            Command::WorktreeCommit {
                session_id,
                turn_id,
                message,
            },
            "git_commit",
            [session, turn, branch, base, msg, files @ ..],
        ) => {
            session_id == session
                && turn_id == turn
                && message == msg
                && branch.starts_with("flint/")
                && object_id(base)
                && commits.is_empty()
                && !files.is_empty()
                && paths_valid(files)
        }
        (
            Command::WorktreeMerge {
                session_id,
                turn_id,
                target_branch,
            },
            "git_merge",
            [session, turn, src, tip, branch, base, files @ ..],
        ) => {
            session_id == session
                && turn_id == turn
                && target_branch == branch
                && src.starts_with("flint/")
                && first == Some(tip)
                && object_id(base)
                && tip != base
                && !files.is_empty()
                && paths_valid(files)
        }
        (
            Command::MergeWorktreeBack {
                session_id,
                turn_id,
                target_branch,
                target_head,
                source_head,
                strategy,
                ..
            },
            "git_merge",
            [
                session,
                turn,
                src,
                tip,
                dest,
                base,
                mode,
                ahead,
                count,
                added,
                removed,
                paths @ ..,
            ],
        ) => {
            let Preview::Merge {
                root,
                branch,
                stats,
                files,
            } = preview
            else {
                return false;
            };
            // The disclosed range is target..source. Neither the target nor
            // a repeated commit can account for another commit ahead.
            let mut seen = HashSet::from([target_head.to_ascii_lowercase()]);
            normalized_path(root) == normalized_path(target)
                && session_id == session
                && turn_id == turn
                && branch == src
                && source_head == tip
                && stats.head == *tip
                && first == Some(tip)
                && target_branch == dest
                && target_head == base
                && *mode == format!("{strategy:?}")
                && commits.len() == stats.ahead as usize
                && commits.iter().all(|c| {
                    c.hash.len() == target_head.len() && seen.insert(c.hash.to_ascii_lowercase())
                })
                && *ahead == stats.ahead.to_string()
                && *count == files.len().to_string()
                && *added == stats.insertions.to_string()
                && *removed == stats.deletions.to_string()
                && !paths.is_empty()
                && paths_valid(paths)
                && paths.iter().eq(files.iter().map(|f| &f.path))
        }
        (
            Command::WorktreeDiscard {
                session_id,
                turn_id,
                confirm: true,
            },
            "git_discard",
            [session, turn, branch, tip, files @ ..],
        ) => {
            session_id == session
                && turn_id == turn
                && branch.starts_with("flint/")
                && object_id(tip)
                && first.is_none_or(|head| head == tip)
                && paths_valid(files)
        }
        (
            Command::PruneStaleWorktrees {
                workspace_id,
                dry_run: Some(false),
                branch: Some(requested),
                after: None,
            },
            "git_discard",
            [session, turn, branch, tip],
        ) => {
            let Preview::Prune(candidate) = preview else {
                return false;
            };
            let owner_matches = match (&candidate.session_id, &candidate.turn_id) {
                (Some(s), Some(t)) => session == s && turn == t,
                // Retained checkouts no longer have a chat to bind the ticket to.
                (None, None) => session == &format!("workspace-{workspace_id}") && turn == branch,
                _ => false,
            };
            candidate.status == PruneStatus::Eligible
                && owner_matches
                && requested == branch
                && branch == &candidate.branch
                && branch
                    .strip_prefix("flint/")
                    .is_some_and(|name| Path::new(target).ends_with(format!("flint-{name}")))
                && object_id(tip)
                && commits.is_empty()
        }
        (
            Command::GitPush {
                remote,
                source_branch,
                target_branch,
                ..
            },
            "git_push",
            [name, source, dest, base, tip],
        ) => {
            remote == name
                && source_branch == source
                && target_branch == dest
                && destination(target)
                && (base.is_empty() || object_id(base))
                && first == Some(tip)
                && base != tip
                && commits.len() <= 120
        }
        _ => false,
    }
}

// Commit and merge-back create new objects. Other operations disclose the
// resulting tip in advance, so a different receipt is not confirmation.
fn matches_head(proposal: &Command, args: &[String], head: &str) -> bool {
    if !object_id(head) {
        return false;
    }
    match proposal {
        Command::WorktreeCommit { .. } => args.get(3).is_some_and(|base| base != head),
        Command::MergeWorktreeBack {
            source_head,
            target_head,
            ..
        } => {
            head.len() == target_head.len()
                && !head.eq_ignore_ascii_case(target_head)
                && !head.eq_ignore_ascii_case(source_head)
        }
        Command::GitPush { .. } => args.get(4).is_some_and(|tip| tip == head),
        _ => args.get(3).is_some_and(|tip| tip == head),
    }
}

fn matches_mcp(proposal: &Command, reviewed: &McpServer) -> bool {
    matches!(proposal, Command::RegisterMcp { server }
        if server.id == reviewed.id && server.workspace_id == reviewed.workspace_id
            && server.read_only == reviewed.read_only && server.arguments == reviewed.arguments
            && server.endpoint == reviewed.endpoint
            && local_path(&reviewed.program) && normalized_path(&server.program) == normalized_path(&reviewed.program))
}

pub(super) fn run(
    exchange: impl FnMut(&Command) -> std::result::Result<Reply, LocalIpcError>,
    proposal: Command,
    approve: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<ExitCode> {
    let Some(result) = resolve(exchange, proposal, approve, Preview::None, err)? else {
        return Ok(ExitCode::FAILURE);
    };
    display::json(out, &result)?;
    Ok(ExitCode::SUCCESS)
}

pub(super) fn prune(
    exchange: impl FnMut(&Command) -> std::result::Result<Reply, LocalIpcError>,
    workspace_id: u32,
    candidate: &PruneCandidate,
    err: &mut dyn Write,
) -> Result<()> {
    let proposal = Command::PruneStaleWorktrees {
        workspace_id,
        dry_run: Some(false),
        branch: Some(candidate.branch.clone()),
        after: None,
    };
    resolve(exchange, proposal, true, Preview::Prune(candidate), err)?.ok_or("回收未获批准")?;
    Ok(())
}

pub(super) fn merge(
    exchange: impl FnMut(&Command) -> std::result::Result<Reply, LocalIpcError>,
    proposal: Command,
    root: &str,
    branch: &str,
    stats: &WorktreeStats,
    files: &[MergeFile],
    err: &mut dyn Write,
) -> Result<String> {
    let preview = Preview::Merge {
        root,
        branch,
        stats,
        files,
    };
    match resolve(exchange, proposal, true, preview, err)? {
        Some(Reply::GitResult { head, .. }) => Ok(head),
        _ => Err("合入未获批准".into()),
    }
}

fn resolve(
    mut exchange: impl FnMut(&Command) -> std::result::Result<Reply, LocalIpcError>,
    proposal: Command,
    approve: bool,
    preview: Preview<'_>,
    err: &mut dyn Write,
) -> Result<Option<Reply>> {
    let review = exchange(&proposal)?;
    let (request_id, expires, valid) = match &review {
        Reply::GitApproval {
            request_id,
            operation,
            target,
            arguments,
            impact,
            risk,
            expires_at_ms,
            commits,
        } if !matches!(proposal, Command::RegisterMcp { .. }) => (
            request_id,
            expires_at_ms,
            matches_git(&proposal, operation, target, arguments, commits, preview)
                && !impact.trim().is_empty()
                && !risk.trim().is_empty(),
        ),
        Reply::McpApproval {
            request_id,
            server,
            digest,
            risk,
            expires_at_ms,
        } if matches!(proposal, Command::RegisterMcp { .. }) => (
            request_id,
            expires_at_ms,
            matches_mcp(&proposal, server)
                && !risk.trim().is_empty()
                && digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        ),
        _ => return Err(LocalIpcError::InvalidFrame.into()),
    };
    if request_id.is_empty()
        || request_id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    // Flush disclosure first. Even a failed stderr write must never grant approval.
    let disclosure = display::disclose(err, &review);
    let current = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() < u128::from(expires.0);
    let approved = approve && valid && current && matches!(disclosure, Ok(true));
    let (resolve, operation) = match review {
        Reply::GitApproval {
            request_id,
            operation,
            arguments,
            ..
        } => (
            Command::ResolveGit {
                request_id,
                approved,
            },
            Some((operation, arguments)),
        ),
        Reply::McpApproval { request_id, .. } => (
            Command::ResolveMcp {
                request_id,
                approved,
            },
            None,
        ),
        _ => return Err(LocalIpcError::InvalidFrame.into()),
    };
    // No reconnect or retry. The owner may already have consumed this decision.
    let result = match exchange(&resolve) {
        Ok(reply) => reply,
        Err(LocalIpcError::Backend(flint_protocol::BackendError::Unavailable { .. }))
            if approved && matches!(proposal, Command::MergeWorktreeBack { .. }) =>
        {
            return Err("合入结果未确认，请核对目标分支，勿重复提交".into());
        }
        Err(e @ LocalIpcError::Backend(_)) => return Err(e.into()),
        Err(LocalIpcError::Closed | LocalIpcError::Io(_)) if approved => {
            return Err(super::failure(
                super::OFFLINE,
                "服务连接中断，审批结果未确认，请核对实际状态，勿重复提交",
            ));
        }
        Err(_) if approved => return Err("审批结果未确认，请核对实际状态，勿重复提交".into()),
        Err(e) => return Err(e.into()),
    };
    if !disclosure.map_err(|_| "无法输出审批详情，未批准")? {
        return Err("审批详情含无法安全显示的内容，未批准".into());
    }
    if !valid || !current {
        return Err("审批内容与请求不符或已过期，未批准".into());
    }
    match (approved, operation, &result) {
        (false, _, Reply::Accepted {}) => {
            writeln!(
                err,
                "已拒绝，未执行。核对详情后可用 --approve 批准本次操作。"
            )?;
            Ok(None)
        }
        (true, None, Reply::Accepted {}) => Ok(Some(result)),
        (
            true,
            Some((expected, args)),
            Reply::GitResult {
                operation, head, ..
            },
        ) if *operation == expected && matches_head(&proposal, &args, head) => Ok(Some(result)),
        (true, _, _) if matches!(proposal, Command::MergeWorktreeBack { .. }) => {
            Err("合入结果未确认，请核对目标分支，勿重复提交".into())
        }
        _ => Err(LocalIpcError::InvalidFrame.into()),
    }
}
