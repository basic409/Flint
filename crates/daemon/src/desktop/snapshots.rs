use super::*;
use flint_core::{NativeToolError, NativeTools};
use flint_protocol::SnapshotEntry;

impl Desktop {
    pub(super) fn snapshots(&self, session: &str) -> Result<DesktopReply> {
        let root = self.workspace_root(self.chat_id(session)?)?;
        let (rows, truncated) = self
            .owner
            .history
            .session_snapshots(session)
            .map_err(unavailable)?;
        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            // Listing is metadata-only. Don't follow paths or start Git for each
            // historical checkout. Preview and restore reopen the exact binding.
            let Some(root) = root.as_deref() else {
                continue;
            };
            let base = match row.checkout.as_deref().map(Path::new) {
                Some(checkout)
                    if row.repository.as_deref().map(Path::new) == Some(root)
                        && checkout
                            == crate::worktree::desktop_checkout(
                                &self.owner.store,
                                session,
                                if self
                                    .owner
                                    .history
                                    .owns_session_checkout(session, &row.turn_id)
                                    .map_err(unavailable)?
                                {
                                    ""
                                } else {
                                    &row.turn_id
                                },
                            ) =>
                {
                    checkout
                }
                Some(_) => continue,
                None => root,
            };
            let Some(relative_path) = NativeTools::snapshot_relative_path(
                dunce::simplified(base),
                dunce::simplified(Path::new(&row.path)),
            ) else {
                continue;
            };
            snapshots.push(SnapshotEntry {
                snapshot_id: row.snapshot_id,
                session_id: session.to_owned(),
                turn_id: row.turn_id,
                relative_path,
                created_at_ms: WireU64(row.created_at_ms),
                existed_before: row.existed,
                size_bytes: WireU64(row.size_bytes),
            });
        }
        Ok(DesktopReply::SessionSnapshots {
            snapshots,
            truncated,
        })
    }

    /// All operator edits use the same admission and checkout checks. No
    /// fallback to the main workspace if a recorded task checkout was lost.
    pub(super) fn turn_tools(
        &mut self,
        session: &str,
        turn: &str,
        write: bool,
    ) -> Result<NativeTools> {
        let id = if write {
            self.idle_chat(session)?
        } else {
            self.chat_id(session)?
        };
        let root = self
            .workspace_root(id)?
            .ok_or_else(|| rejected("会话未绑定工作区"))?;
        if write {
            for active in self.active.keys().chain(self.compactions.sessions()) {
                if let Some(other) = self.workspace_root(self.chat_id(active)?)?
                    && crate::worktree::overlaps(&root, &other)
                {
                    return Err(rejected("请先结束此工作区内正在运行的任务"));
                }
            }
        }
        let store = &self.owner.store;
        let tree = self
            .owner
            .history
            .desktop_worktree(session, turn)
            .map_err(unavailable)?
            .map(|record| crate::Worktree::reopen_desktop(&root, store, session, turn, &record))
            .transpose()
            .map_err(|_| rejected("任务工作树、分支或基准已改变，请检查后刷新"))?;
        if write && tree.as_ref().is_some_and(|tree| tree.tip() != tree.base()) {
            return Err(rejected("该轮变更已提交，请在 Git 中审阅和撤回"));
        }
        let target = tree.as_ref().map_or(root.as_path(), crate::Worktree::root);
        let history = if write {
            History::open(store)
        } else {
            History::read_only(store)
        }
        .map_err(unavailable)?;
        let native = NativeTools::open(target, history).map_err(unavailable)?;
        native
            .verify_root(target)
            .map_err(|_| rejected("工作区路径已改变，请重新选择工作区"))?;
        Ok(native)
    }

    pub(super) fn snapshot(
        &mut self,
        session: &str,
        id: &str,
        restore: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<DesktopReply> {
        let turn = self
            .owner
            .history
            .snapshot_turn(session, id)
            .map_err(unavailable)?
            .ok_or_else(|| rejected("找不到此快照，请刷新列表"))?;
        let mut tools = self.turn_tools(session, &turn, restore)?;
        if !restore {
            let preview = tools
                .preview_snapshot_diff(session, &turn, id)
                .map_err(|_| rejected("无法预览，请检查快照内容、路径和文件状态"))?;
            return Ok(DesktopReply::SnapshotDiff { preview });
        }
        let backup_snapshot_id = tools
            .restore_snapshot(
                session,
                &turn,
                id,
                crate::now_ms().map_err(unavailable)?,
                cancelled,
            )
            .map_err(|error| match error {
                NativeToolError::History(flint_storage::HistoryError::Invalid(
                    "session has unfinished changes",
                )) => rejected("工作区还有未完成的任务、审批或变更，暂时无法恢复"),
                NativeToolError::TargetChanged => rejected("文件或路径已改变，请刷新后重试"),
                _ => rejected("恢复未完成，请检查安全备份、文件占用和写入权限"),
            })?;
        Ok(DesktopReply::SnapshotRestored { backup_snapshot_id })
    }
}
