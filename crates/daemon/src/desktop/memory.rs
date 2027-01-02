//! Only live desktop commands can change project notes. Neither model tools
//! nor project files are a source of new entries.
use super::{DesktopReply, History, Result, chat_number, mcp, redact, rejected, unavailable};
use crate::ExecutionError;
use flint_core::{ApiKey, memory};
use flint_protocol::WorkspaceMemoryDraft;
use flint_storage::HistoryError;

pub(super) fn list(db: &History, workspace_id: u32) -> Result<DesktopReply> {
    if db.workspace(workspace_id).map_err(unavailable)?.is_none() {
        return Err(rejected("项目不存在"));
    }
    let mut memories = db.workspace_memories(workspace_id).map_err(unavailable)?;
    if !memories.is_empty() {
        // Even with an unavailable key store, keep IDs visible for deletion.
        let keys = mcp::keys(db).ok();
        for entry in &mut memories {
            if !keys.as_ref().is_some_and(|keys| {
                memory::safe_text(&entry.title, &entry.content, |s| redact(s, keys))
            }) {
                entry.title = "[redacted]".into();
                entry.content = "[redacted]".into();
            }
        }
    }
    Ok(DesktopReply::WorkspaceMemories {
        workspace_id,
        memories,
    })
}

pub(super) fn save(
    db: &History,
    workspace_id: u32,
    id: Option<u32>,
    draft: WorkspaceMemoryDraft,
) -> Result<DesktopReply> {
    if db.workspace(workspace_id).map_err(unavailable)?.is_none() {
        return Err(rejected("项目不存在"));
    }
    let keys = mcp::keys(db)?;
    if !memory::safe_text(&draft.title, &draft.content, |s| redact(s, &keys)) {
        return Err(rejected("请检查项目记忆的长度、格式，并移除敏感信息"));
    }
    let memory = db
        .upsert_workspace_memory(
            workspace_id,
            id,
            &draft,
            crate::now_ms().map_err(unavailable)?,
        )
        .map_err(|error| match error {
            HistoryError::Invalid(_) => rejected("项目记忆不存在或已达到条目上限"),
            _ => unavailable(error),
        })?;
    Ok(DesktopReply::WorkspaceMemorySaved {
        workspace_id,
        memory,
    })
}

pub(super) fn delete(db: &History, workspace_id: u32, id: u32) -> Result<DesktopReply> {
    db.delete_workspace_memory(workspace_id, id)
        .map_err(|error| match error {
            HistoryError::Invalid(_) => rejected("项目记忆不存在"),
            _ => unavailable(error),
        })?;
    Ok(DesktopReply::Accepted {})
}

/// Resolve the binding from the admitted session, including for isolated Git
/// checkouts. Never infer a workspace from paths supplied by a model.
pub(crate) fn reference<'a>(
    db: &History,
    session: &str,
    chat: &flint_core::ChatRequest,
    input_capacity: usize,
    routed_keys: impl Iterator<Item = &'a ApiKey>,
) -> crate::Result<String> {
    let id = chat_number(session).ok_or(ExecutionError::State)?;
    let workspace = db.chat_workspace(id)?.ok_or(ExecutionError::Workspace)?;
    let memories = db.workspace_memories(workspace)?;
    if !memories.iter().any(|entry| entry.enabled) {
        return Ok(String::new());
    }
    let input_capacity = memory::remaining_capacity(chat, input_capacity);
    if input_capacity == 0 {
        return Ok(String::new());
    }
    // Include keys rotated since admission. Fail closed without disabling chat.
    let Ok(mut keys) = mcp::keys(db) else {
        return Ok(String::new());
    };
    keys.extend(routed_keys.cloned());
    Ok(memory::reference(&memories, input_capacity, |s| {
        redact(s, &keys)
    }))
}
