//! The preview never opens a ticket. An explicit apply uses the exact same
//! forecast, including both heads, on the original connection.
use super::{
    Command, Exchange, LocalIpcError, MergeCheck, MergeStrategy, Reply, Result, Worktree,
    WorktreeStats, Write, display, json, line, managed, review, worktree_id,
};
use flint_protocol::MergeFile;
use serde_json::Value;

pub(super) struct Forecast<'a> {
    tree: Worktree<'a>,
    branch: String,
    target_branch: String,
    target_head: String,
    stats: WorktreeStats,
    merge_check: MergeCheck,
    conflicts: Vec<String>,
    files: Vec<MergeFile>,
}

pub(super) fn preflight<'a>(
    exchange: &mut Exchange<'_>,
    tree: Worktree<'a>,
) -> Result<Forecast<'a>> {
    let Reply::WorktreeMergePreflight {
        workspace_id,
        session_id,
        turn_id,
        branch,
        target_branch,
        target_head,
        merge_base,
        stats,
        merge_check,
        conflicts,
        files,
    } = exchange(&Command::PreflightMergeWorktree {
        workspace_id: tree.workspace,
        session_id: tree.session.into(),
        turn_id: tree.turn.into(),
        target_branch: None,
    })?
    else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    if workspace_id != tree.workspace
        || session_id != tree.session
        || turn_id != tree.turn
        || !managed(&branch)
        || review::branch_name(&target_branch).is_none()
        || !review::object_id(&target_head)
        || [&stats.head, &merge_base]
            .iter()
            .any(|oid| oid.len() != target_head.len() || !review::object_id(oid))
        || !matches!(
            (merge_check, conflicts.is_empty()),
            (MergeCheck::Conflicts, false) | (MergeCheck::Clean | MergeCheck::Unavailable, true)
        )
    {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    Ok(Forecast {
        tree,
        branch,
        target_branch,
        target_head,
        stats,
        merge_check,
        conflicts,
        files,
    })
}

impl Forecast<'_> {
    fn summary(&self) -> Value {
        let tree = &self.tree;
        // Preserve exact relative Git paths and full object IDs.
        json!({
            "workspace_id": tree.workspace, "worktree_id": worktree_id(tree.workspace, tree.session, tree.turn),
            "branch": self.branch, "target_branch": display::plain(&self.target_branch),
            "target_head": self.target_head, "merge_check": self.merge_check, "conflicts": self.conflicts,
        })
    }

    pub(super) fn print(&self, json: bool, out: &mut dyn Write) -> Result<()> {
        if json {
            return line(out, &self.summary());
        }
        writeln!(out, "BRANCH\tTARGET\tMERGE\tCONFLICTS")?;
        writeln!(
            out,
            "{}\t{}\t{:?}\t{}",
            self.branch,
            display::clip(&display::plain(&self.target_branch), 48),
            self.merge_check,
            self.conflicts.len()
        )?;
        for path in &self.conflicts {
            writeln!(out, "{}", path.escape_debug())?;
        }
        Ok(())
    }

    fn apply(
        &self,
        exchange: &mut Exchange<'_>,
        strategy: MergeStrategy,
        err: &mut dyn Write,
    ) -> Result<String> {
        match self.merge_check {
            MergeCheck::Conflicts => {
                self.print(false, err)?;
                return Err("合入存在冲突，请先解决上述文件冲突".into());
            }
            MergeCheck::Unavailable => return Err("无法完成合入预检，未批准".into()),
            MergeCheck::Clean => {}
        }
        if self.stats.dirty_files != 0 {
            return Err("工作树有未提交变更，请先用 flint git commit 提交并重新预检".into());
        }
        if self.stats.ahead == 0
            || self.files.is_empty()
            || self.stats.head.eq_ignore_ascii_case(&self.target_head)
        {
            return Err("没有需要合入的新变更".into());
        }
        // The ticket names the repository by path, whereas preflight uses the
        // workspace ID. Bind those identities before disclosing the proposal.
        let workspace = super::workspaces(exchange)?
            .into_iter()
            .find(|w| w.workspace_id == self.tree.workspace)
            .ok_or(LocalIpcError::InvalidFrame)?;
        // A shortened path or branch can name a different object. Reject a
        // lossy disclosure before asking the owner to open a ticket.
        if [&workspace.root_path, &self.target_branch]
            .into_iter()
            .chain(self.files.iter().map(|file| &file.path))
            .any(|name| display::plain(name) != *name)
        {
            return Err("无法完整显示合入分支或路径，未批准".into());
        }
        let proposal = Command::MergeWorktreeBack {
            workspace_id: self.tree.workspace,
            session_id: self.tree.session.into(),
            turn_id: self.tree.turn.into(),
            target_branch: self.target_branch.clone(),
            target_head: self.target_head.clone(),
            source_head: self.stats.head.clone(),
            strategy,
        };
        review::merge(
            exchange,
            proposal,
            &workspace.root_path,
            &self.branch,
            &self.stats,
            &self.files,
            err,
        )
    }

    pub(super) fn merge(
        &self,
        exchange: &mut Exchange<'_>,
        strategy: MergeStrategy,
        apply: bool,
        json: bool,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<()> {
        let head = if apply {
            Some(self.apply(exchange, strategy, err)?)
        } else {
            None
        };
        let strategy = match strategy {
            MergeStrategy::Merge => "merge",
            MergeStrategy::Squash => "squash",
        };
        if json {
            let mut result = self.summary();
            result["dry_run"] = json!(!apply);
            result["strategy"] = json!(strategy);
            result["stats"] = json!(self.stats);
            result["file_count"] = json!(self.files.len());
            result["head"] = json!(head);
            return line(out, &result);
        }
        let mode = if apply { "applied" } else { "dry-run" };
        let stats = &self.stats;
        writeln!(
            out,
            "{mode}  {strategy}  FILES {}  +{} -{}  DIRTY {}  AHEAD {}  BEHIND {}",
            self.files.len(),
            stats.insertions,
            stats.deletions,
            stats.dirty_files,
            stats.ahead,
            stats.behind
        )?;
        self.print(false, out)?;
        if let Some(head) = head {
            writeln!(out, "HEAD {head}")?;
        }
        Ok(())
    }
}
