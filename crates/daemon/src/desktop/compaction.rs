//! Keep provider waits off the serialized desktop control plane.
use super::*;
use flint_core::CancellationToken;
use std::thread::{Builder, JoinHandle};

struct Job {
    cancel: CancellationToken,
    worker: JoinHandle<CompactionState>,
}

#[derive(Default)]
pub(super) struct Jobs {
    running: HashMap<String, Job>,
    recent: VecDeque<(String, CompactionState)>,
}

impl Jobs {
    pub(super) fn running(&self, session: &str) -> bool {
        self.running.contains_key(session)
    }

    pub(super) fn sessions(&self) -> impl Iterator<Item = &String> {
        self.running.keys()
    }

    pub(super) fn len(&self) -> usize {
        self.running.len()
    }

    pub(super) fn reap(&mut self) {
        for (session, job) in self.running.extract_if(|_, job| job.worker.is_finished()) {
            let state = job.worker.join().unwrap_or(CompactionState::Failed);
            self.recent.push_front((session, state));
            self.recent.truncate(32);
        }
    }

    pub(super) fn shutdown(&mut self) {
        for job in self.running.values() {
            job.cancel.cancel();
        }
        for (_, job) in self.running.drain() {
            let _ = job.worker.join();
        }
    }

    pub(super) fn status(&mut self, session: &str) -> Result<DesktopReply> {
        self.reap();
        let state = if self.running(session) {
            CompactionState::Running
        } else {
            self.recent
                .iter()
                .find(|(id, _)| id == session)
                .map(|(_, state)| *state)
                .ok_or_else(|| rejected("未找到此次压缩记录"))?
        };
        Ok(DesktopReply::ContextCompaction { state })
    }
}

impl Desktop {
    pub(super) fn compact_context(&mut self, session: String) -> Result<DesktopReply> {
        self.reap()?;
        if self.compactions.running(&session) {
            return self.compactions.status(&session);
        }
        let id = self.idle_chat(&session)?;
        if self.active.len() + self.compactions.len() >= MAX_ACTIVE {
            return Err(rejected("当前任务较多，请稍后再试"));
        }
        let db = &self.owner.history;
        if db.chat_uses_cli(id).map_err(unavailable)? {
            return Err(rejected("当前会话由命令行工具管理上下文"));
        }
        if db.last_turn(&session).map_err(unavailable)? == 0 {
            return Ok(DesktopReply::ContextCompaction {
                state: CompactionState::Empty,
            });
        }
        let routing = db.desktop_settings().map_err(unavailable)?.routing;
        if routing.summarizer_cli.is_some() {
            return Err(rejected(
                "CLI 摘要需要在对话轮次中批准，手动压缩请先选择 API 摘要模型",
            ));
        }
        let role = if routing.summarizer.is_some() {
            ModelRole::Summarizer
        } else {
            ModelRole::Executor
        };
        let mut routes = routes(&self.owner, &self.mcp_permits, id, role, AgentMode::Ask)?;
        if matches!(routes.primary, Route::Local { .. }) {
            return Err(rejected("手动压缩请先选择 API 摘要模型"));
        }
        // Without an automatic or dedicated summarizer, routes only loaded
        // the current executor's key. Manual summaries need every provider.
        if routing.summarizer.is_none() && routes.summarizer.is_none() {
            routes.mcp.keys = mcp::keys(db)?;
        }
        let store = self.owner.store.clone();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let target = session.clone();
        let worker = Builder::new()
            .name("flint-compact".into())
            .spawn(move || {
                SessionBackend::compact_context(&store, target, &routes, &stop)
                    .unwrap_or(CompactionState::Failed)
            })
            .map_err(unavailable)?;
        self.compactions.recent.retain(|(id, _)| id != &session);
        self.compactions
            .running
            .insert(session, Job { cancel, worker });
        Ok(DesktopReply::ContextCompaction {
            state: CompactionState::Running,
        })
    }
}
