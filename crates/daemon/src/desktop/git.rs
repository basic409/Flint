//! Desktop-only Git proposals. Model tools have no path into this dispatcher.
use super::{
    AgentMode, Desktop, DesktopCommand as Cmd, DesktopReply as Reply, Path, PathBuf, Result,
    WireU64, rejected, unavailable,
};
use crate::{
    Worktree, now_ms,
    worktree::catalog::{LocalGit, commits, valid_hash},
};
use flint_core::GitRootIdentity;
use flint_protocol::GitCommit;
use flint_storage::{PermissionRequestRecord, PermissionRequestState, PermissionRevocation};
use std::{
    collections::HashMap,
    sync::Weak,
    time::{Duration, Instant},
};

mod local;
mod publish;
#[path = "worktrees.rs"]
mod worktrees;

pub(super) type Pending = HashMap<String, Ticket>;

pub(super) struct Ticket {
    command: Cmd,
    connection: Weak<()>,
    repository: GitRootIdentity,
    checkout: Option<GitRootIdentity>,
    deadline: Instant,
    session: String,
    digest: [u8; 32],
}

struct Plan {
    git: LocalGit,
    repo: PathBuf,
    tree: Option<Worktree>,
    session: String,
    turn: String,
    operation: &'static str,
    target: String,
    arguments: Vec<String>,
    impact: &'static str,
    risk: &'static str,
    before: String,
    commits: Vec<GitCommit>,
    paths: Vec<String>,
    // Private state used to invalidate approval. Never serialized to the client or log.
    binding: String,
}

impl Plan {
    fn fingerprint(&self, command: &Cmd) -> Result<[u8; 32]> {
        let bytes = serde_json::to_vec(&(
            command,
            &self.repo,
            self.operation,
            &self.target,
            &self.arguments,
            self.impact,
            self.risk,
            &self.before,
            &self.commits,
            &self.paths,
            &self.binding,
        ))
        .map_err(unavailable)?;
        Ok(*blake3::hash(&bytes).as_bytes())
    }

    fn read(&self, root: &Path, args: &[&str]) -> Result<String> {
        self.git
            .read(root, args)
            .map_err(|_| rejected("Git 检查失败，请检查本地仓库、分支和操作状态"))
    }

    fn write(&self, root: &Path, args: &[&str], cancelled: &dyn Fn() -> bool) -> Result<()> {
        if cancelled() {
            return Err(stale());
        }
        self.git
            .write(root, args, cancelled)
            .map_err(|_| rejected("Git 操作未确认完成，请核对工作区与索引，勿自动重试"))
    }

    fn tree(&self) -> Result<&Worktree> {
        self.tree
            .as_ref()
            .ok_or_else(|| rejected("轮次未绑定工作树"))
    }

    fn review(
        &mut self,
        desktop: &Desktop,
        command: &Cmd,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        match command {
            Cmd::GitSwitchBranch { branch, create, .. } => self.switch(branch, *create),
            Cmd::WorktreeCommit { message, .. } => self.commit(desktop, message, cancelled),
            Cmd::MergeWorktreeBack { .. } => self.merge_back(desktop, command, cancelled),
            Cmd::WorktreeMerge { target_branch, .. } => {
                self.merge(desktop, target_branch, cancelled)
            }
            Cmd::WorktreeDiscard { confirm: true, .. } => self.discard(desktop, cancelled),
            Cmd::GitPush {
                remote,
                source_branch,
                target_branch,
                ..
            } => self.publish(remote, source_branch, target_branch),
            _ => Err(rejected("请明确确认放弃或清理此轮工作树")),
        }
    }
}

fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.len() > 200
        || branch.eq_ignore_ascii_case("HEAD")
        || branch.starts_with('-')
        || branch.to_ascii_lowercase().starts_with("flint/")
        || branch.contains("..")
        || branch.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || part.ends_with('.')
                || part.ends_with(".lock")
        })
        || !branch
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '_' | '.' | '-'))
    {
        return Err(rejected("无效或受保留的分支名"));
    }
    Ok(())
}

fn stale() -> flint_protocol::BackendError {
    rejected("Git 审批已失效，请刷新并重新审阅")
}

impl Desktop {
    pub(super) fn expire_git(&mut self) -> Result<()> {
        if self.git.is_empty() {
            return Ok(());
        }
        let now = now_ms().map_err(unavailable)?;
        let mut expired = Vec::new();
        for (id, ticket) in &self.git {
            let reason = if ticket.connection.strong_count() == 0 {
                PermissionRevocation::Disconnected
            } else if Instant::now() >= ticket.deadline {
                PermissionRevocation::Expired
            } else {
                continue;
            };
            self.owner
                .history
                .revoke_permission_request(id, &ticket.session, id, reason, now)
                .map_err(unavailable)?;
            expired.push(id.to_owned());
        }
        for id in expired {
            self.git.remove(&id);
        }
        Ok(())
    }

    fn git_plan(&mut self, command: &Cmd, cancelled: &dyn Fn() -> bool) -> Result<Plan> {
        self.reap()?;
        if let Cmd::PruneStaleWorktrees {
            workspace_id,
            dry_run: Some(false),
            branch: Some(branch),
            after: None,
        } = command
        {
            return self.prune_plan(*workspace_id, branch, cancelled);
        }
        let (repo, tree, session, turn) = match command {
            Cmd::GitSwitchBranch { workspace_id, .. } | Cmd::GitPush { workspace_id, .. } => (
                self.git_root(*workspace_id)?,
                None,
                format!("workspace-{workspace_id}"),
                "operator".into(),
            ),
            Cmd::WorktreeCommit {
                session_id,
                turn_id,
                ..
            }
            | Cmd::MergeWorktreeBack {
                session_id,
                turn_id,
                ..
            }
            | Cmd::WorktreeMerge {
                session_id,
                turn_id,
                ..
            }
            | Cmd::WorktreeDiscard {
                session_id,
                turn_id,
                ..
            } => {
                let tree = self.task_tree(session_id, turn_id)?;
                let id = self.chat_id(session_id)?;
                if !matches!(command, Cmd::WorktreeDiscard { .. })
                    && (self.owner.history.chat_mode(id).map_err(unavailable)?
                        == Some(AgentMode::Ask)
                        || !self
                            .owner
                            .history
                            .git_turn_completed(session_id, turn_id)
                            .map_err(unavailable)?)
                {
                    return Err(rejected("仅允许提交和合并已完成且允许写入的轮次"));
                }
                (
                    tree.repository().to_owned(),
                    Some(tree),
                    session_id.to_owned(),
                    turn_id.to_owned(),
                )
            }
            _ => return Err(stale()),
        };
        for active in self.active.keys() {
            if let Some(other) = self.workspace_root(self.chat_id(active)?)?
                && crate::worktree::overlaps(&repo, &other)
            {
                return Err(rejected("请先结束该项目内的活动任务"));
            }
        }
        if cancelled() {
            return Err(stale());
        }
        let git = LocalGit::new(&repo).map_err(|_| rejected("无法核验项目 Git 配置"))?;
        let before = match &tree {
            Some(tree) => tree.tip().to_owned(),
            None => git
                .head(&repo)
                .map_err(|_| rejected("仓库需要有效的初始提交"))?,
        };
        let target = tree
            .as_ref()
            .map_or(repo.as_path(), Worktree::root)
            .to_str()
            .ok_or_else(stale)?
            .to_owned();
        let mut plan = Plan {
            git,
            repo,
            tree,
            session,
            turn,
            operation: "",
            target,
            arguments: Vec::new(),
            impact: "",
            risk: "",
            before,
            commits: Vec::new(),
            paths: Vec::new(),
            binding: String::new(),
        };
        plan.review(self, command, cancelled)?;
        if cancelled() {
            return Err(stale());
        }
        Ok(plan)
    }

    pub(super) fn propose_git(
        &mut self,
        command: Cmd,
        connection: Weak<()>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        if self.git.len() >= 8 || connection.strong_count() == 0 {
            return Err(rejected("Git 审批连接不可用或待审请求过多"));
        }
        let plan = self.git_plan(&command, cancelled)?;
        let repository = GitRootIdentity::repository(&plan.repo).map_err(|_| stale())?;
        let checkout = plan
            .tree
            .as_ref()
            .map(|tree| GitRootIdentity::checkout(tree.root()))
            .transpose()
            .map_err(|_| stale())?;
        let digest = plan.fingerprint(&command)?;
        let now = now_ms().map_err(unavailable)?;
        let db = &mut self.owner.history;
        let id = db.git_request_id().map_err(unavailable)?;
        let mut audit_args = plan.arguments.clone();
        for entry in &plan.commits {
            audit_args.push(format!("{} {}", entry.hash, entry.subject));
        }
        let record = PermissionRequestRecord {
            request_id: id.to_owned(),
            session_id: plan.session,
            task_id: id.to_owned(),
            turn_id: plan.turn,
            operation_fingerprint: digest,
            operation: plan.operation.into(),
            target: plan.target,
            arguments: audit_args,
            impact: plan.impact.into(),
            risk: plan.risk.into(),
            created_at_ms: now,
            expires_at_ms: now + 120_000,
            state: PermissionRequestState::Pending,
            resolved_at_ms: None,
            consumed_at_ms: None,
        };
        if db
            .register_permission_request(&record)
            .map_err(|_| rejected("无法持久化完整审批，请检查提交数量与披露长度"))?
            .state
            != PermissionRequestState::Pending
        {
            return Err(stale());
        }
        self.git.insert(
            id.to_owned(),
            Ticket {
                command,
                connection,
                repository,
                checkout,
                deadline: Instant::now() + Duration::from_secs(120),
                session: record.session_id,
                digest,
            },
        );
        Ok(Reply::GitApproval {
            request_id: id,
            operation: record.operation,
            target: record.target,
            arguments: plan.arguments,
            impact: record.impact,
            risk: record.risk,
            expires_at_ms: WireU64(record.expires_at_ms),
            commits: plan.commits,
        })
    }

    pub(super) fn resolve_git(
        &mut self,
        id: &str,
        approved: bool,
        connection: Weak<()>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        if !self
            .git
            .get(id)
            .is_some_and(|t| t.connection.ptr_eq(&connection))
        {
            return Err(stale());
        }
        let ticket = self.git.remove(id).ok_or_else(stale)?;
        let result = self.execute_git(id, &ticket, approved, cancelled);
        if result.is_err() {
            self.owner
                .history
                .revoke_permission_request(
                    id,
                    &ticket.session,
                    id,
                    PermissionRevocation::Invalidated,
                    now_ms().map_err(unavailable)?,
                )
                .map_err(unavailable)?;
        }
        result
    }

    fn execute_git(
        &mut self,
        id: &str,
        ticket: &Ticket,
        approved: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        if !self
            .owner
            .history
            .reply_permission_request(
                id,
                &ticket.session,
                id,
                approved,
                now_ms().map_err(unavailable)?,
            )
            .map_err(unavailable)?
        {
            return Err(stale());
        }
        if !approved {
            return Ok(Reply::Accepted {});
        }
        let _repository = ticket.repository.lock().map_err(|_| stale())?;
        let checkout = ticket
            .checkout
            .as_ref()
            .map(GitRootIdentity::lock)
            .transpose()
            .map_err(|_| stale())?;
        let plan = self.git_plan(&ticket.command, cancelled)?;
        if plan.fingerprint(&ticket.command)? != ticket.digest
            || cancelled()
            || Instant::now() >= ticket.deadline
            || ticket.connection.strong_count() == 0
        {
            return Err(stale());
        }
        let db = &mut self.owner.history;
        if !db
            .consume_permission_request(
                id,
                &ticket.session,
                id,
                ticket.digest,
                now_ms().map_err(unavailable)?,
            )
            .map_err(unavailable)?
        {
            return Err(stale());
        }
        db.begin_git_action(id, &plan.before).map_err(unavailable)?;
        let result = if matches!(ticket.command, Cmd::PruneStaleWorktrees { .. }) {
            plan.prune(self, checkout, cancelled)
        } else {
            plan.apply(&ticket.command, id, checkout, cancelled, &self.owner.store)
        };
        let db = &mut self.owner.history;
        db.finish_git_action(
            id,
            result.as_ref().ok().map(|(head, _)| head.as_str()),
            now_ms().map_err(unavailable)?,
        )
        .map_err(|_| rejected("Git 操作结果未能落库，请人工核对，勿重复执行"))?;
        let (head, compare_url) = result?;
        Ok(Reply::GitResult {
            operation: plan.operation.into(),
            head,
            compare_url,
        })
    }
}
