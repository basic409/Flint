//! Project views use the desktop owner's inventory and Git approvals exclusively.
use super::{
    Command, LocalIpcError, MISSING, Reply, Result, display, failure, line, normalized_path,
    positive, review,
};
use flint_protocol::{MergeCheck, PruneStatus, Workspace, WorktreeStats};
use serde::Serialize;
use serde_json::json;
use std::{fs, io::Write};

type Exchange<'a> = dyn FnMut(&Command) -> std::result::Result<Reply, LocalIpcError> + 'a;

pub(super) struct Options<'a> {
    view: View,
    workspace: Option<&'a str>,
    json: bool,
}

enum View {
    Worktrees,
    Preflight {
        workspace_id: u32,
        session_id: String,
        turn_id: String,
    },
    Prune {
        apply: bool,
    },
    Memory,
}

pub(super) fn parse<'a>(args: &[&'a str]) -> Option<Options<'a>> {
    let (mut view, mut rest) = match args {
        ["worktrees", "list", rest @ ..] => (View::Worktrees, rest),
        ["worktrees", "prune", rest @ ..] => (View::Prune { apply: false }, rest),
        ["worktrees", "preflight", id, rest @ ..] => {
            let (workspace, owner) = id.split_once(':')?;
            let (session, turn) = owner.split_once(':')?;
            (
                View::Preflight {
                    workspace_id: positive(workspace)?,
                    session_id: review::session_id(session)?,
                    turn_id: review::turn_id(turn)?,
                },
                rest,
            )
        }
        ["memory", "list", rest @ ..] => (View::Memory, rest),
        _ => return None,
    };
    let mut workspace = None;
    let mut json = false;
    while !rest.is_empty() {
        rest = match rest {
            ["--json", tail @ ..] if !json => {
                json = true;
                tail
            }
            ["--apply", tail @ ..] if matches!(view, View::Prune { apply: false }) => {
                view = View::Prune { apply: true };
                tail
            }
            ["--workspace", value, tail @ ..]
                if workspace.is_none() && !matches!(view, View::Preflight { .. }) =>
            {
                if value.trim().is_empty()
                    || value.starts_with('-')
                    || value.contains(char::is_control)
                    || (value.bytes().all(|b| b.is_ascii_digit()) && positive(value).is_none())
                {
                    return None;
                }
                workspace = Some(*value);
                tail
            }
            _ => return None,
        };
    }
    Some(Options {
        view,
        workspace,
        json,
    })
}

pub(super) fn workspaces(exchange: &mut Exchange<'_>) -> Result<Vec<Workspace>> {
    match exchange(&Command::Sessions {
        before: None,
        archived: None,
    })? {
        Reply::Sessions {
            workspaces: Some(rows),
            ..
        } => Ok(rows),
        _ => Err(LocalIpcError::InvalidFrame.into()),
    }
}

fn workspace_id(exchange: &mut Exchange<'_>, selector: Option<&str>) -> Result<u32> {
    if let Some(id) = selector.and_then(positive) {
        return Ok(id);
    }
    let missing = || {
        failure(
            MISSING,
            "找不到已登记的工作区，请运行 flint workspaces 并用 --workspace 指定 ID 或根目录",
        )
    };
    let directory = selector.unwrap_or(".");
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(p)) =
        std::path::Path::new(directory).components().next()
        && !matches!(
            p.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        )
    {
        return Err(missing());
    }
    let path = fs::canonicalize(directory).map_err(|_| missing())?;
    let path = normalized_path(path.to_str().ok_or_else(missing)?);
    let rows = workspaces(exchange)?;
    // Only implicit lookup can walk upwards. An explicit typo must never
    // select a parent workspace for --apply.
    rows.iter()
        .filter(|w| {
            let root = normalized_path(&w.root_path);
            root == path || (selector.is_none() && path.starts_with(root))
        })
        .max_by_key(|w| normalized_path(&w.root_path).components().count())
        .map(|w| w.workspace_id)
        .ok_or_else(missing)
}

pub(super) fn run(
    mut exchange: impl FnMut(&Command) -> std::result::Result<Reply, LocalIpcError>,
    options: Options<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<()> {
    let json = options.json;
    let workspace_id = match &options.view {
        View::Preflight { workspace_id, .. } => *workspace_id,
        _ => workspace_id(&mut exchange, options.workspace)?,
    };
    match options.view {
        View::Worktrees => list(&mut exchange, workspace_id, json, out),
        View::Preflight {
            session_id,
            turn_id,
            ..
        } => preflight(&mut exchange, workspace_id, session_id, turn_id, json, out),
        View::Prune { apply } => prune(&mut exchange, workspace_id, apply, json, out, err),
        View::Memory => memory(&mut exchange, workspace_id, json, out),
    }
}

fn memory(exchange: &mut Exchange<'_>, id: u32, json: bool, out: &mut dyn Write) -> Result<()> {
    let Reply::WorkspaceMemories {
        workspace_id,
        memories,
    } = exchange(&Command::ListWorkspaceMemories { workspace_id: id })?
    else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    if workspace_id != id {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    // Never serialize a memory draft, even into a temporary JSON value.
    #[derive(Serialize)]
    struct Note {
        id: u32,
        title: String,
        pinned: bool,
        enabled: bool,
    }
    let memories: Vec<_> = memories
        .into_iter()
        .map(|m| Note {
            id: m.id,
            title: display::field(m.title),
            pinned: m.pinned,
            enabled: m.enabled,
        })
        .collect();
    if json {
        return line(out, &json!({ "workspace_id": id, "memories": memories }));
    }
    writeln!(out, "ID\tPINNED\tENABLED\tTITLE")?;
    for m in memories {
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            m.id,
            m.pinned,
            m.enabled,
            display::clip(&m.title, 48)
        )?;
    }
    Ok(())
}

fn managed(branch: &str) -> bool {
    branch.strip_prefix("flint/task-").is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

// The cursor may advance even when all checkouts on a page have disappeared.
// Finish and validate the full preview before allowing any approval.
fn pages<T>(
    mut fetch: impl FnMut(Option<String>) -> Result<(Vec<T>, Option<String>)>,
    branch: impl Fn(&T) -> &str,
) -> Result<Vec<T>> {
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let (page, next) = fetch(after.clone())?;
        let mut previous = after.as_deref().unwrap_or_default();
        for name in page.iter().map(&branch) {
            if !managed(name) || name <= previous {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            previous = name;
        }
        if let Some(cursor) = next.as_deref()
            && (!managed(cursor) || cursor < previous || next == after)
        {
            return Err(LocalIpcError::InvalidFrame.into());
        }
        rows.extend(page);
        if next.is_none() {
            return Ok(rows);
        }
        after = next;
    }
}

#[derive(Serialize)]
struct Tree {
    worktree_id: Option<String>,
    branch: String,
    active: bool,
    merge_check: MergeCheck,
    stats: Option<WorktreeStats>,
}

fn list(exchange: &mut Exchange<'_>, id: u32, json: bool, out: &mut dyn Write) -> Result<()> {
    let mut target = None;
    let rows = pages(
        |after| {
            let Reply::WorkspaceWorktrees {
                workspace_id,
                target_branch,
                target_head,
                worktrees,
                next_after,
            } = exchange(&Command::ListWorkspaceWorktrees {
                workspace_id: id,
                after,
            })?
            else {
                return Err(LocalIpcError::InvalidFrame.into());
            };
            let current = (target_branch, target_head);
            if workspace_id != id || target.as_ref().is_some_and(|old| old != &current) {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            target = Some(current);
            Ok((worktrees, next_after))
        },
        |tree| &tree.branch,
    )?;
    let (target_branch, target_head) = target.ok_or(LocalIpcError::InvalidFrame)?;
    let target_branch = display::plain(&target_branch);
    let worktrees: Vec<_> = rows
        .into_iter()
        .map(|tree| {
            let worktree_id = tree
                .session_id
                .zip(tree.turn_id)
                .map(|(session, turn)| display::plain(&format!("{id}:{session}:{turn}")));
            Tree {
                worktree_id,
                branch: tree.branch,
                active: tree.active,
                merge_check: tree.merge_check,
                stats: tree.stats,
            }
        })
        .collect();
    if json {
        return display::json(
            out,
            &json!({
                "workspace_id": id, "target_branch": target_branch, "target_head": target_head,
                "worktrees": worktrees,
            }),
        );
    }
    writeln!(out, "WORKSPACE {id}  TARGET {target_branch}")?;
    writeln!(
        out,
        "WORKTREE_ID\tBRANCH\tDIRTY\tLINES\tAHEAD\tBEHIND\tMERGE"
    )?;
    for tree in worktrees {
        let stats = match tree.stats {
            Some(s) => format!(
                "{}\t+{} -{}\t{}\t{}",
                s.dirty_files, s.insertions, s.deletions, s.ahead, s.behind
            ),
            None => "-\t-\t-\t-".into(),
        };
        writeln!(
            out,
            "{}\t{}\t{stats}\t{:?}",
            tree.worktree_id.as_deref().unwrap_or("-"),
            tree.branch,
            tree.merge_check
        )?;
    }
    Ok(())
}

fn preflight(
    exchange: &mut Exchange<'_>,
    id: u32,
    session: String,
    turn: String,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let Reply::WorktreeMergePreflight {
        workspace_id,
        session_id,
        turn_id,
        branch,
        target_branch,
        target_head,
        merge_check,
        conflicts,
        ..
    } = exchange(&Command::PreflightMergeWorktree {
        workspace_id: id,
        session_id: session.clone(),
        turn_id: turn.clone(),
        target_branch: None,
    })?
    else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    if workspace_id != id
        || session_id != session
        || turn_id != turn
        || !managed(&branch)
        || !matches!(
            (merge_check, conflicts.is_empty()),
            (MergeCheck::Conflicts, false) | (MergeCheck::Clean | MergeCheck::Unavailable, true)
        )
    {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    let target_branch = display::plain(&target_branch);
    if json {
        // These are the owner's exact relative Git paths, not clipped previews.
        return line(
            out,
            &json!({
                "workspace_id": id, "worktree_id": display::plain(&format!("{id}:{session}:{turn}")),
                "branch": branch, "target_branch": target_branch, "target_head": target_head,
                "merge_check": merge_check, "conflicts": conflicts,
            }),
        );
    }
    writeln!(out, "BRANCH\tTARGET\tMERGE\tCONFLICTS")?;
    writeln!(
        out,
        "{branch}\t{target_branch}\t{merge_check:?}\t{}",
        conflicts.len()
    )?;
    for path in conflicts {
        writeln!(out, "{}", path.escape_debug())?;
    }
    Ok(())
}

fn prune(
    exchange: &mut Exchange<'_>,
    id: u32,
    apply: bool,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<()> {
    let candidates = pages(
        |after| match exchange(&Command::PruneStaleWorktrees {
            workspace_id: id,
            dry_run: Some(true),
            branch: None,
            after,
        })? {
            Reply::WorktreePrunePreview {
                workspace_id,
                dry_run: true,
                candidates,
                next_after,
            } if workspace_id == id => Ok((candidates, next_after)),
            _ => Err(LocalIpcError::InvalidFrame.into()),
        },
        |c| &c.branch,
    )?;
    let mut pruned = Vec::new();
    if apply {
        for candidate in candidates
            .iter()
            .filter(|c| c.status == PruneStatus::Eligible)
        {
            if let Err(error) = review::prune(&mut *exchange, id, candidate, err) {
                writeln!(
                    err,
                    "已确认回收 {} 棵，{} 未确认，已停止。请重新预览并核对实际状态。",
                    pruned.len(),
                    candidate.branch
                )?;
                return Err(error);
            }
            pruned.push(&candidate.branch);
        }
    }
    if json {
        return display::json(
            out,
            &json!({
                "workspace_id": id, "dry_run": !apply, "candidates": candidates, "pruned": pruned,
            }),
        );
    }
    let mode = if apply { "apply" } else { "dry-run" };
    writeln!(out, "WORKSPACE {id}  {mode}")?;
    writeln!(out, "BRANCH\tSTATUS\tACTION")?;
    for candidate in candidates {
        let action = match candidate.status {
            PruneStatus::Eligible if apply => "pruned",
            PruneStatus::Eligible => "would prune",
            _ => "skip",
        };
        writeln!(
            out,
            "{}\t{:?}\t{action}",
            candidate.branch, candidate.status
        )?;
    }
    Ok(())
}
