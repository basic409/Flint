//! The history worker serializes queue mutation and dispatch. Only active
//! chats can own pending work, so at most MAX_ACTIVE * LIMIT prompts exist.
use super::*;
use flint_protocol::{FollowUpAttachment, FollowUpQueueSnapshot, QueuedFollowUp};
use tokio::sync::mpsc;

const LIMIT: usize = 8;

pub(super) enum Images {
    Staged { turn: String, ids: Vec<String> },
    Reserved(images::Reserved),
}

pub(super) struct Submission {
    pub session_id: String,
    pub turn_id: String,
    pub prompt: String,
    pub mode: Option<AgentMode>,
    pub role: ModelRole,
    pub cli: bool,
    pub images: Option<Images>,
}

pub(super) struct Pending {
    turn: Submission,
    preview: String,
    created_at_ms: WireU64,
}

pub(super) struct ActiveTurn {
    pub backend: SessionBackend,
    turn_id: String,
    policy: AgentMode,
    revision: u64,
    pending: VecDeque<Pending>,
    stopped: Option<&'static str>,
}

impl ActiveTurn {
    pub(super) fn busy(&self) -> crate::Result<bool> {
        self.backend.busy()
    }
}

impl Desktop {
    /// Wait on the existing terminal watch as well as the IPC inbox. A quiet
    /// or disconnected client need not poll to advance its queue.
    pub(crate) fn next_read<T>(&mut self, inbox: &mut mpsc::Receiver<T>) -> Option<T> {
        if let Some((id, turn)) = self.deferred_finish.take()
            && self.active.get(&id).is_some_and(|a| a.turn_id == turn)
        {
            let _ = self.finish_turn(&id);
        }
        loop {
            let waits: Vec<_> = self
                .active
                .iter()
                .filter(|(_, active)| !active.pending.is_empty())
                .map(|(session, active)| {
                    Box::pin(async move {
                        active.backend.wait_finished().await;
                        session.clone()
                    })
                })
                .collect();
            if waits.is_empty() {
                return inbox.blocking_recv();
            }
            let finished = self.runtime.block_on(async {
                tokio::select! {
                    biased;
                    (id, _, _) = futures_util::future::select_all(waits) => Ok(id),
                    read = inbox.recv() => Err(read),
                }
            });
            match finished {
                Err(read) => return read,
                Ok(id) => {
                    // Give an already waiting cancel/clear one chance before
                    // dispatch. Defer only once so readers cannot starve it.
                    match inbox.try_recv() {
                        Ok(read) => {
                            self.deferred_finish =
                                Some((id.clone(), self.active[&id].turn_id.clone()));
                            return Some(read);
                        }
                        Err(mpsc::error::TryRecvError::Disconnected) => return None,
                        Err(mpsc::error::TryRecvError::Empty) => {}
                    }
                    // A background failure is reported on that chat's snapshot.
                    let _ = self.finish_turn(&id);
                }
            }
        }
    }

    pub(super) fn reap(&mut self) -> Result<()> {
        self.compactions.reap();
        let mut done = Vec::new();
        for (id, active) in &self.active {
            if !active.busy().map_err(unavailable)? {
                done.push(id.to_owned());
            }
        }
        for id in done {
            self.finish_turn(&id)?;
        }
        Ok(())
    }

    fn finish_turn(&mut self, session: &str) -> Result<()> {
        let Some(mut active) = self.active.remove(session) else {
            return Ok(());
        };
        // The slot can close just before the terminal commit. Always join
        // before inspecting the durable outcome or opening the next writer.
        let joined = self.runtime.block_on(active.backend.shutdown());
        // A successful stop already published its reason. An explicit clear
        // may have acknowledged it while the worker was shutting down.
        if active.stopped.is_some() {
            return joined.map_err(unavailable);
        }
        if joined.is_err()
            || !self
                .owner
                .history
                .follow_up_allowed(session, &active.turn_id)
                .unwrap_or(false)
        {
            self.queue_aborts
                .insert(session.into(), "上一轮未正常完成或审批被拒绝，已清空队列");
            if active.pending.is_empty() {
                return joined.map_err(unavailable);
            }
        } else if let Some(next) = active.pending.pop_front()
            && self.start_turn(next.turn, active.pending).is_err()
        {
            self.queue_aborts
                .insert(session.into(), "后续任务启动失败，已清空队列");
        }
        Ok(())
    }

    pub(super) fn control_turn(
        &mut self,
        session: String,
        command: BackendControl,
    ) -> Result<DesktopReply> {
        let active = self
            .active
            .get_mut(&session)
            .ok_or_else(|| rejected("当前会话没有正在执行的任务"))?;
        let reason = match &command {
            BackendControl::Cancel { .. } => Some("用户取消了任务，已清空队列"),
            BackendControl::Reply {
                approved: false, ..
            } => Some("审批被拒绝，已清空队列"),
            _ => None,
        };
        let cancel_current = matches!(&command,
            BackendControl::Cancel { task_id } if task_id == &active.turn_id);
        if let Err(error) = self.runtime.block_on(active.backend.control(command)) {
            // The worker may have sealed its slot but the next turn is still
            // ours to stop. A stale task ID must never cancel a newer turn.
            if !cancel_current || active.busy().map_err(unavailable)? {
                return Err(error);
            }
            if active.pending.is_empty() {
                return Err(error);
            }
        }
        if let Some(reason) = reason {
            active.stopped = Some(reason);
            active.pending.clear();
            self.queue_aborts.insert(session, reason);
        }
        Ok(DesktopReply::Accepted {})
    }

    pub(super) fn reserved_images(&self) -> usize {
        self.active
            .values()
            .flat_map(|a| &a.pending)
            .map(|p| match &p.turn.images {
                Some(Images::Reserved(files)) => files.len(),
                _ => 0,
            })
            .sum()
    }

    // A sibling's queue activity must not wake this session's subscription.
    // A new active turn also advances the durable event head.
    pub(crate) fn queue_revision(&self, session: &str) -> u64 {
        if self.queue_aborts.contains_key(session) {
            return u64::MAX;
        }
        self.active.get(session).map_or(0, |active| active.revision)
    }

    pub(crate) fn queue_snapshot(&self, session: &str) -> FollowUpQueueSnapshot {
        let entries = self
            .active
            .get(session)
            .into_iter()
            .flat_map(|a| &a.pending)
            .enumerate()
            .map(|(index, item)| QueuedFollowUp {
                queue_id: item.turn.turn_id.clone(),
                position: index as u32 + 1,
                preview: item.preview.clone(),
                created_at_ms: item.created_at_ms,
            })
            .collect();
        FollowUpQueueSnapshot {
            session_id: session.to_owned(),
            entries,
            aborted_reason: self
                .queue_aborts
                .get(session)
                .map(|reason| (*reason).to_owned()),
        }
    }

    pub(super) fn queue_reply(
        &self,
        session: &str,
        queue_id: Option<String>,
    ) -> Result<DesktopReply> {
        self.chat_id(session)?;
        Ok(DesktopReply::FollowUpQueue {
            queue_id,
            queue: self.queue_snapshot(session),
        })
    }

    pub(super) fn remove_queued(
        &mut self,
        session: &str,
        id: Option<&str>,
    ) -> Result<DesktopReply> {
        if let Some(id) = id {
            let removed = self.active.get_mut(session).and_then(|active| {
                let index = active.pending.iter().position(|p| p.turn.turn_id == id)?;
                active.revision = active.revision.wrapping_add(1);
                active.pending.remove(index)
            });
            if removed.is_none() {
                return Err(rejected("队列条目不存在或已经开始执行"));
            }
        } else {
            if let Some(active) = self.active.get_mut(session) {
                active.pending.clear();
                active.revision = active.revision.wrapping_add(1);
            }
            self.queue_aborts.remove(session);
        }
        self.queue_reply(session, None)
    }

    pub(super) fn enqueue(
        &mut self,
        session: String,
        prompt: String,
        attachments: Vec<FollowUpAttachment>,
        mode: Option<AgentMode>,
    ) -> Result<DesktopReply> {
        let id = self.chat_id(&session)?;
        if !SessionBackend::valid_prompt(&prompt) {
            return Err(rejected("提示不能为空或超过 64 KiB"));
        }
        let previous_policy = self.active.get(&session).map(|a| a.policy);
        self.reap()?;
        // A delayed QueueFollowUp must not turn into an idle send after a
        // failure. ClearFollowUpQueue or a new explicit send acknowledges it.
        if let Some(reason) = self.queue_aborts.get(&session) {
            return Err(rejected(reason));
        }
        if let Some(active) = self.active.get(&session) {
            if let Some(reason) = active.stopped {
                return Err(rejected(reason));
            }
            if active.pending.len() >= LIMIT {
                return Err(rejected("每个会话最多排队 8 条后续任务"));
            }
        }
        let db = &self.owner.history;
        let persisted = db.chat_mode(id).map_err(unavailable)?;
        if mode.is_some() && persisted.is_some() && mode != persisted {
            return Err(rejected("会话权限已变化，请刷新后重试"));
        }
        let cli = db.chat_uses_cli(id).map_err(unavailable)?;
        let role = if db.chat_uses_planner(id).map_err(unavailable)? {
            ModelRole::Planner
        } else {
            ModelRole::Executor
        };
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(unavailable)?;
        let queue_id = format!("queued-{:032x}", u128::from_le_bytes(nonce));
        let created_at_ms = WireU64(crate::now_ms().map_err(unavailable)?);
        // Mask the full input before truncating, including keys crossing the preview boundary.
        let preview = redact(&session_mask(db)(prompt.clone()), &[])
            .chars()
            .filter(|c| !c.is_control())
            .take(96)
            .collect();
        let images = if attachments.is_empty() {
            None
        } else if cli {
            return Err(rejected("CLI 会话不支持图片"));
        } else {
            let (turn, ids) = images::Uploads::selection(attachments)?;
            Some(if self.active.contains_key(&session) {
                Images::Reserved(self.uploads.reserve(&session, turn, ids)?)
            } else {
                // An idle send can still fail admission. Keep its uploads
                // available for retry until the worker accepts the turn.
                Images::Staged { turn, ids }
            })
        };
        let turn = Submission {
            session_id: session.clone(),
            turn_id: queue_id.clone(),
            prompt,
            // Older clients may set a per-turn Ask policy without persisting
            // one. Do not silently promote their follow-up to SandboxAuto.
            mode: mode
                .or(persisted)
                .or_else(|| self.active.get(&session).map(|a| a.policy))
                .or(previous_policy),
            role,
            cli,
            images,
        };
        if let Some(active) = self.active.get_mut(&session) {
            active.revision = active.revision.wrapping_add(1);
            active.pending.push_back(Pending {
                turn,
                preview,
                created_at_ms,
            });
        } else {
            self.start_turn(turn, VecDeque::new())?;
        }
        self.queue_reply(&session, Some(queue_id))
    }

    pub(super) fn start_turn(
        &mut self,
        turn: Submission,
        pending: VecDeque<Pending>,
    ) -> Result<()> {
        let Submission {
            session_id,
            turn_id,
            prompt,
            mode,
            role,
            cli,
            mut images,
        } = turn;
        let id = self.chat_id(&session_id)?;
        if self.active.contains_key(&session_id) {
            return Err(rejected("当前会话正在生成"));
        }
        if self.compactions.running(&session_id) {
            return Err(rejected("正在压缩上下文，请稍后再试"));
        }
        if self.active.len() + self.compactions.len() >= MAX_ACTIVE {
            return Err(rejected("已有 4 个会话正在生成，请稍后再试"));
        }
        let db = &self.owner.history;
        let persisted = db.chat_mode(id).map_err(unavailable)?;
        if mode.is_some() && persisted.is_some() && mode != persisted {
            return Err(rejected("会话权限已变化，请刷新后重试"));
        }
        let root = self.workspace_root(id)?;
        if db.chat_uses_cli(id).map_err(unavailable)? != cli {
            return Err(rejected("会话引擎已变化，请刷新后重试"));
        }
        // This is the turn's permission ceiling. A planner delegates
        // within it and never receives editing authority itself.
        let policy = if cli || root.is_none() || role == ModelRole::Summarizer {
            AgentMode::Ask
        } else {
            persisted.or(mode).unwrap_or(AgentMode::SandboxAuto)
        };
        let config = if cli && let Some(profile) = db.chat_cli_engine(id).map_err(unavailable)? {
            let Profile { profile, digest } = engines::driver(&self.owner, &profile)?;
            Engine::Profile { profile, digest }
        } else if cli {
            let workspace = db
                .chat_workspace(id)
                .map_err(unavailable)?
                .ok_or_else(|| rejected("未绑定项目"))?;
            let (directory, digest) = db
                .cli(workspace)
                .map_err(unavailable)?
                .ok_or_else(|| rejected("未登记只读 CLI"))?;
            Engine::Cli {
                directory: directory.into(),
                digest,
                kind: db.cli_adapter(workspace).map_err(unavailable)?,
            }
        } else {
            let mut routes = routes(&self.owner, &self.mcp_permits, id, role, policy)?;
            if let Some(images) = &mut images {
                if matches!(routes.primary, Route::Local { .. }) {
                    return Err(rejected("本地 CLI 暂不支持图片，请选择 API 模型"));
                }
                routes.images = match images {
                    Images::Staged { turn, ids } => self.uploads.load(&session_id, turn, ids)?,
                    Images::Reserved(files) => files.load(&session_id)?,
                };
            }
            Engine::Byok(Box::new(routes))
        };
        let (capture, terminal) = flint_cli_host::terminal();
        let backend = self
            .runtime
            .block_on(SessionBackend::open_chat(
                &self.owner,
                &session_id,
                config,
                root,
                capture,
            ))
            .map_err(unavailable)?;
        let task = StartTask {
            session_id: session_id.clone(),
            task_id: turn_id.clone(),
            turn_id: turn_id.clone(),
            mode: policy,
            prompt,
        };
        // Journal readers have independent cursors. A lost reply cannot
        // cause a second dispatch with the same turn identity.
        match self.runtime.block_on(backend.start(task)) {
            Ok(reader) => drop(reader),
            Err(error) => {
                self.runtime
                    .block_on(backend.shutdown())
                    .map_err(unavailable)?;
                return Err(error);
            }
        }
        match images {
            Some(Images::Reserved(_)) => {}
            Some(Images::Staged { turn, ids }) if turn != turn_id => {
                for id in ids {
                    self.uploads.remove(&session_id, Some(&turn), Some(&id));
                }
            }
            _ => self.uploads.remove(&session_id, Some(&turn_id), None),
        }
        self.terminals.retain(|(id, _, _)| *id != session_id);
        // Keep at most four captures total, including finished turns.
        // Never evict a live sibling when a different session starts.
        if self.terminals.len() >= MAX_ACTIVE
            && let Some(i) = self
                .terminals
                .iter()
                .position(|(s, _, _)| !self.active.contains_key(s))
        {
            self.terminals.remove(i);
        }
        self.terminals
            .push_back((session_id.clone(), turn_id.clone(), terminal));
        self.queue_aborts.remove(&session_id);
        self.active.insert(
            session_id,
            ActiveTurn {
                backend,
                turn_id,
                policy,
                revision: 0,
                pending,
                stopped: None,
            },
        );
        Ok(())
    }
}
