//! Project views use the desktop owner's inventory and Git approvals exclusively.
use super::{
    Command, LocalIpcError, MISSING, Reply, Result, display, failure, line, normalized_path,
    positive, review, sessions,
};
use flint_protocol::{
    MergeCheck, MergeStrategy, PruneStatus, Workspace, WorkspaceWorktree, WorktreeStats,
};
use serde::Serialize;
use serde_json::json;
use std::{fs, io::Write};

type Exchange<'a> = dyn FnMut(&Command) -> std::result::Result<Reply, LocalIpcError> + 'a;

mod merge;

pub(super) struct Options<'a> {
    view: View<'a>,
    workspace: Option<&'a str>,
    json: bool,
}

struct Worktree<'a> {
    workspace: u32,
    session: &'a str,
    turn: &'a str,
}

impl<'a> Worktree<'a> {
    fn parse(id: &'a str) -> Option<Self> {
        let (workspace, owner) = id.split_once(':')?;
        let (session, turn) = owner.split_once(':')?;
        sessions::chat_number(session)?;
        if !review::valid_turn_id(turn) || display::plain(id) != id {
            return None;
        }
        Some(Self {
            workspace: positive(workspace)?,
            session,
            turn,
        })
    }
}

enum View<'a> {
    Worktrees,
    Create {
        base: Option<String>,
        title: Option<&'a str>,
    },
    Preflight(Worktree<'a>),
    Merge {
        tree: Worktree<'a>,
        strategy: Option<MergeStrategy>,
        apply: bool,
    },
    Prune {
        apply: bool,
    },
    Memory,
}

pub(super) fn message(error: &(dyn std::error::Error + 'static)) -> String {
    match error.downcast_ref::<LocalIpcError>() {
        Some(LocalIpcError::Backend(flint_protocol::BackendError::Rejected { reason })) => {
            // Only fixed owner diagnostics are safe to repeat on stderr.
            match reason.as_str() {
                "会话仍在运行，不能回收"
                | "工作树含未提交、未跟踪或忽略文件，不能回收"
                | "任务未完成，不能回收"
                | "工作树已锁定或仍有 Git 操作，不能回收"
                | "Git 审批已失效，请刷新并重新审阅"
                | "无法核验工作树归属、Git 配置或提交，请刷新后重试"
                | "无法安全完成合入预检，请检查 Git 版本、分支、索引与变更规模"
                | "Git 检查失败，请检查本地仓库、分支和操作状态"
                | "无法核验项目 Git 配置"
                | "仓库需要有效的初始提交"
                | "无效或受保留的分支名"
                | "隔离任务创建失败，请检查工作区、项目规则与 Git 状态"
                | "请等待任务完成后再合入"
                | "请先结束该项目内的活动任务"
                | "仅允许提交和合并已完成且允许写入的轮次"
                | "目标分支已在其他工作树打开"
                | "工作区有变更、未完成的 Git 操作或分支冲突，已停止，请先人工处理"
                | "没有需要合入的新变更"
                | "请在 Git 面板提交工作树变更，再重新预检"
                | "无法持久化完整审批，请检查提交数量与披露长度"
                | "Git 审批连接不可用或待审请求过多"
                | "预检包含未经本轮审阅的文件，请核对基准分支"
                | "Git 操作未确认完成，请核对工作区与索引，勿自动重试"
                | "Git 操作结果未能落库，请人工核对，勿重复执行"
                | "无法安全恢复文件，请人工核对工作区"
                | "目标本地分支不存在"
                | "项目目录不可用，请检查路径与访问权限" => reason.clone(),
                _ => "服务拒绝了项目请求，请核对工作区、工作树状态和审批条件".into(),
            }
        }
        Some(_) => "无法核验项目响应，请运行 flint doctor 检查服务版本".into(),
        None if error.is::<serde_json::Error>() => "无法写入项目结果，请检查标准输出".into(),
        None => super::report_message(error),
    }
}

pub(super) fn workspace_selector(value: &str) -> Option<&str> {
    if value.trim().is_empty()
        || value.starts_with('-')
        || value.contains(char::is_control)
        || (value.bytes().all(|b| b.is_ascii_digit()) && positive(value).is_none())
    {
        return None;
    }
    Some(value)
}

pub(super) fn parse<'a>(args: &[&'a str]) -> Option<Options<'a>> {
    let (mut view, mut rest) = match args {
        ["worktrees", "list", rest @ ..] => (View::Worktrees, rest),
        ["worktrees", "create", rest @ ..] => (
            View::Create {
                base: None,
                title: None,
            },
            rest,
        ),
        ["worktrees", "prune", rest @ ..] => (View::Prune { apply: false }, rest),
        ["worktrees", "preflight", id, rest @ ..] => (View::Preflight(Worktree::parse(id)?), rest),
        ["worktrees", "merge", id, rest @ ..] => (
            View::Merge {
                tree: Worktree::parse(id)?,
                strategy: None,
                apply: false,
            },
            rest,
        ),
        ["memory", "list", rest @ ..] => (View::Memory, rest),
        _ => return None,
    };
    let mut workspace = None;
    let mut json = false;
    while !rest.is_empty() {
        rest = match (&mut view, rest) {
            (_, ["--json", tail @ ..]) if !json => {
                json = true;
                tail
            }
            (View::Create { base, .. }, ["--base", value, tail @ ..]) if base.is_none() => {
                *base = Some(review::branch_name(value)?);
                tail
            }
            (View::Create { title, .. }, ["--title", value, tail @ ..]) if title.is_none() => {
                *title = Some(sessions::title(value)?);
                tail
            }
            (View::Merge { strategy, .. }, ["--strategy", value, tail @ ..])
                if strategy.is_none() =>
            {
                *strategy = Some(match *value {
                    "merge" => MergeStrategy::Merge,
                    "squash" => MergeStrategy::Squash,
                    _ => return None,
                });
                tail
            }
            (View::Prune { apply } | View::Merge { apply, .. }, ["--apply", tail @ ..])
                if !*apply =>
            {
                *apply = true;
                tail
            }
            (kind, ["--workspace", value, tail @ ..])
                if workspace.is_none() && !matches!(kind, View::Preflight(_)) =>
            {
                workspace = Some(workspace_selector(value)?);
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

pub(super) fn workspace_id(exchange: &mut Exchange<'_>, selector: Option<&str>) -> Result<u32> {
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
    if !path.is_dir() {
        return Err(missing());
    }
    let path = normalized_path(path.to_str().ok_or_else(missing)?);
    let rows = workspaces(exchange)?;
    // Only implicit lookup can walk upwards. An explicit typo must never
    // select a parent workspace for --apply.
    rows.iter()
        .filter(|w| {
            let root = normalized_path(&w.root_path);
            root.is_absolute() && (root == path || (selector.is_none() && path.starts_with(root)))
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
        View::Preflight(tree) | View::Merge { tree, .. } => {
            if options.workspace.is_some()
                && workspace_id(&mut exchange, options.workspace)? != tree.workspace
            {
                return Err(failure(
                    super::ARGUMENT,
                    "--workspace 与工作树 ID 中的工作区不一致",
                ));
            }
            tree.workspace
        }
        _ => workspace_id(&mut exchange, options.workspace)?,
    };
    match options.view {
        View::Worktrees => list(&mut exchange, workspace_id, json, out),
        View::Create { base, title } => create(&mut exchange, workspace_id, base, title, json, out),
        View::Preflight(tree) => merge::preflight(&mut exchange, tree)?.print(json, out),
        View::Merge {
            tree,
            strategy,
            apply,
        } => {
            let forecast = merge::preflight(&mut exchange, tree)?;
            forecast.merge(
                &mut exchange,
                strategy.unwrap_or(MergeStrategy::Merge),
                apply,
                json,
                out,
                err,
            )
        }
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

fn valid_owner(session: Option<&str>, turn: Option<&str>) -> bool {
    match (session, turn) {
        // A newly provisioned checkout has an owner before its first turn.
        (Some(s), turn) => {
            sessions::chat_number(s).is_some() && turn.is_none_or(review::valid_turn_id)
        }
        (None, None) => true,
        _ => false,
    }
}

// A shortened ID could select a different turn when copied into preflight.
fn worktree_id(workspace: u32, session: &str, turn: &str) -> Option<String> {
    let id = format!("{workspace}:{session}:{turn}");
    (display::plain(&id) == id).then_some(id)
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

struct Inventory {
    target_branch: String,
    target_head: String,
    rows: Vec<WorkspaceWorktree>,
}

fn inventory(exchange: &mut Exchange<'_>, id: u32) -> Result<Inventory> {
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
            if workspace_id != id
                || !review::object_id(&current.1)
                || target.as_ref().is_some_and(|old| old != &current)
                || worktrees.iter().any(|tree| {
                    !valid_owner(tree.session_id.as_deref(), tree.turn_id.as_deref())
                        || tree
                            .stats
                            .as_ref()
                            .is_some_and(|s| !review::object_id(&s.head))
                })
            {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            target = Some(current);
            Ok((worktrees, next_after))
        },
        |tree| &tree.branch,
    )?;
    let (target_branch, target_head) = target.ok_or(LocalIpcError::InvalidFrame)?;
    Ok(Inventory {
        target_branch,
        target_head,
        rows,
    })
}

fn create(
    exchange: &mut Exchange<'_>,
    workspace_id: u32,
    base_branch: Option<String>,
    title: Option<&str>,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let Reply::Created { session } = exchange(&Command::CreateWorktreeSession {
        workspace_id,
        base_branch,
    })?
    else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    let id = session.session_id;
    if sessions::chat_number(&id).is_none() || session.workspace_id != Some(workspace_id) {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    // Provisioning has committed. Never retry it or delete a checkout on a
    // failed rename or inventory read. Give the caller the recovery ID.
    if let Some(title) = title
        && !matches!(
            exchange(&Command::RenameSession {
                session_id: id.clone(),
                title: title.into(),
            }),
            Ok(Reply::Accepted {})
        )
    {
        return Err(failure(
            1,
            format!("已创建会话 {id}，标题未确认，请用 flint rename 修改"),
        ));
    }
    let missing = || {
        failure(
            1,
            format!(
                "已创建会话 {id}，分支未确认，请用 flint worktrees list --workspace {workspace_id} 核对"
            ),
        )
    };
    let inventory = inventory(exchange, workspace_id).map_err(|_| missing())?;
    let mut matches = inventory
        .rows
        .into_iter()
        .filter(|row| row.session_id.as_deref() == Some(&id));
    let tree = matches.next().ok_or_else(missing)?;
    if matches.next().is_some() || !review::object_id(&tree.base_commit) {
        return Err(missing());
    }
    if json {
        return line(
            out,
            &json!({
                "session_id": id, "workspace_id": workspace_id, "branch": tree.branch,
                "base_commit": tree.base_commit,
            }),
        );
    }
    writeln!(out, "SESSION_ID\tWORKSPACE_ID\tBRANCH\tBASE_COMMIT")?;
    writeln!(
        out,
        "{id}\t{workspace_id}\t{}\t{}",
        tree.branch, tree.base_commit
    )?;
    Ok(())
}

fn list(exchange: &mut Exchange<'_>, id: u32, json: bool, out: &mut dyn Write) -> Result<()> {
    let Inventory {
        target_branch,
        target_head,
        rows,
    } = inventory(exchange, id)?;
    let target_branch = display::plain(&target_branch);
    let worktrees: Vec<_> = rows
        .into_iter()
        .map(|tree| {
            let worktree_id = tree
                .session_id
                .zip(tree.turn_id)
                .and_then(|(session, turn)| worktree_id(id, &session, &turn));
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
        // The generic disclosure formatter shortens 64-digit hashes. These
        // validated Git object IDs must agree with the preflight response.
        return line(
            out,
            &json!({
                "workspace_id": id, "target_branch": target_branch, "target_head": target_head,
                "worktrees": worktrees,
            }),
        );
    }
    writeln!(
        out,
        "WORKSPACE {id}  TARGET {}",
        display::clip(&target_branch, 48)
    )?;
    writeln!(
        out,
        "WORKTREE_ID\tBRANCH\tACTIVE\tDIRTY\tLINES\tAHEAD\tBEHIND\tMERGE"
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
            "{}\t{}\t{}\t{stats}\t{:?}",
            tree.worktree_id.as_deref().unwrap_or("-"),
            tree.branch,
            tree.active,
            tree.merge_check
        )?;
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
            } if workspace_id == id
                && candidates.iter().all(|c| {
                    valid_owner(c.session_id.as_deref(), c.turn_id.as_deref())
                        && !(c.status == PruneStatus::Eligible
                            && c.session_id.is_some()
                            && c.turn_id.is_none())
                }) =>
            {
                Ok((candidates, next_after))
            }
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
