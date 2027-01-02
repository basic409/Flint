//! Memory bodies stay on the IPC path. Only summaries reach either renderer.
use super::{
    Command, Exchange, LocalIpcError, MISSING, Reply, Result, display, failure, line, positive,
};
use flint_protocol::{BackendError, WorkspaceMemory, WorkspaceMemoryDraft};
use serde::Serialize;
use serde_json::json;
use std::io::Write;

const MISSING_NOTE: &str = "项目记忆不存在，请运行 flint memory list 核对 ID 和工作区";

pub(super) enum Operation {
    List,
    Add(WorkspaceMemoryDraft),
    Set(u32, Flag),
    Remove(u32),
}

pub(super) enum Flag {
    Pinned(bool),
    Enabled(bool),
}

// Match the storage limits in Unicode scalar values, including whitespace.
// The owner additionally checks for sensitive content using its own redactor.
fn valid_text(text: &str, multiline: bool) -> bool {
    let max = if multiline { 2048 } else { 96 };
    text.len() <= max * 4
        && !text.trim().is_empty()
        && text.chars().count() <= max
        && !text.chars().any(|c| {
            (c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
                || matches!(
                    c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}' | '\u{feff}'
                )
        })
}

impl Operation {
    pub(super) fn parse<'a, 'b>(args: &'a [&'b str]) -> Option<(Self, &'a [&'b str])> {
        Some(match args {
            ["list", rest @ ..] => (Self::List, rest),
            ["add", title, rest @ ..] if !title.starts_with("--") && valid_text(title, false) => (
                Self::Add(WorkspaceMemoryDraft {
                    title: (*title).into(),
                    content: String::new(),
                    pinned: false,
                    enabled: true,
                }),
                rest,
            ),
            [verb @ ("pin" | "unpin"), id, rest @ ..] => {
                (Self::Set(positive(id)?, Flag::Pinned(*verb == "pin")), rest)
            }
            [verb @ ("enable" | "disable"), id, rest @ ..] => (
                Self::Set(positive(id)?, Flag::Enabled(*verb == "enable")),
                rest,
            ),
            ["remove", id, rest @ ..] => (Self::Remove(positive(id)?), rest),
            _ => return None,
        })
    }

    pub(super) fn option<'a, 'b>(&mut self, args: &'a [&'b str]) -> Option<&'a [&'b str]> {
        let Self::Add(draft) = self else { return None };
        match args {
            ["--content", value, rest @ ..]
                if draft.content.is_empty()
                    && !value.starts_with("--")
                    && valid_text(value, true) =>
            {
                draft.content = (*value).into();
                Some(rest)
            }
            ["--pinned", rest @ ..] if !draft.pinned => {
                draft.pinned = true;
                Some(rest)
            }
            ["--disabled", rest @ ..] if draft.enabled => {
                draft.enabled = false;
                Some(rest)
            }
            _ => None,
        }
    }

    pub(super) fn run(
        self,
        exchange: &mut Exchange<'_>,
        workspace_id: u32,
        json: bool,
        out: &mut dyn Write,
    ) -> Result<()> {
        let note = match self {
            Self::List => {
                let memories = list(exchange, workspace_id)?
                    .into_iter()
                    .map(Note::from)
                    .collect::<Vec<_>>();
                if json {
                    return line(
                        out,
                        &json!({ "workspace_id": workspace_id, "memories": memories }),
                    );
                }
                writeln!(out, "ID\tPINNED\tENABLED\tTITLE")?;
                for note in memories {
                    note.row(out)?;
                }
                return Ok(());
            }
            Self::Remove(id) => {
                crate::accepted(exchange(&Command::DeleteWorkspaceMemory {
                    workspace_id,
                    id,
                })?)?;
                if json {
                    return line(
                        out,
                        &json!({ "workspace_id": workspace_id, "removed_id": id }),
                    );
                }
                writeln!(out, "已删除工作区 {workspace_id} 的记忆 {id}")?;
                return Ok(());
            }
            Self::Add(draft) => save(exchange, workspace_id, None, draft)?,
            Self::Set(id, flag) => {
                let current = list(exchange, workspace_id)?
                    .into_iter()
                    .find(|m| m.id == id)
                    .ok_or_else(|| failure(MISSING, MISSING_NOTE))?;
                let (pinned, enabled) = match flag {
                    Flag::Pinned(value) => (value, current.enabled),
                    Flag::Enabled(value) => (current.pinned, value),
                };
                if (pinned, enabled) == (current.pinned, current.enabled) {
                    Note::from(current)
                } else {
                    // When keys are unavailable the owner substitutes a marker.
                    // Never persist it in place of the original text.
                    if current.title == "[redacted]" || current.content == "[redacted]" {
                        return Err(failure(1, "项目记忆已脱敏，无法安全更新，请检查系统密钥库"));
                    }
                    if !valid_text(&current.title, false) || !valid_text(&current.content, true) {
                        return Err(LocalIpcError::InvalidFrame.into());
                    }
                    let draft = WorkspaceMemoryDraft {
                        title: current.title,
                        content: current.content,
                        pinned,
                        enabled,
                    };
                    save(exchange, workspace_id, Some(id), draft)?
                }
            }
        };
        if json {
            return line(
                out,
                &json!({ "workspace_id": workspace_id, "memory": note }),
            );
        }
        writeln!(out, "ID\tPINNED\tENABLED\tTITLE")?;
        note.row(out)
    }
}

fn list(exchange: &mut Exchange<'_>, workspace_id: u32) -> Result<Vec<WorkspaceMemory>> {
    let Reply::WorkspaceMemories {
        workspace_id: actual,
        memories,
    } = exchange(&Command::ListWorkspaceMemories { workspace_id })?
    else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    let mut ids = std::collections::HashSet::new();
    if workspace_id != actual || memories.iter().any(|m| m.id == 0 || !ids.insert(m.id)) {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    Ok(memories)
}

fn save(
    exchange: &mut Exchange<'_>,
    workspace_id: u32,
    id: Option<u32>,
    memory: WorkspaceMemoryDraft,
) -> Result<Note> {
    let request = Command::UpsertWorkspaceMemory {
        workspace_id,
        id,
        memory,
    };
    let reply = match exchange(&request) {
        // The owner shares one diagnostic for a full insert and a vanished
        // update. Capacity only applies to inserts, even at 32 entries.
        Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
            if id.is_some() && reason == "项目记忆不存在或已达到条目上限" =>
        {
            return Err(failure(MISSING, MISSING_NOTE));
        }
        result => result?,
    };
    let (
        Command::UpsertWorkspaceMemory { memory: draft, .. },
        Reply::WorkspaceMemorySaved {
            workspace_id: actual,
            memory,
        },
    ) = (request, reply)
    else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    if workspace_id != actual
        || memory.id == 0
        || id.is_some_and(|id| id != memory.id)
        || draft.title != memory.title
        || draft.content != memory.content
        || draft.pinned != memory.pinned
        || draft.enabled != memory.enabled
    {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    Ok(Note::from(memory))
}

#[derive(Serialize)]
struct Note {
    id: u32,
    title: String,
    pinned: bool,
    enabled: bool,
}

impl From<WorkspaceMemory> for Note {
    fn from(m: WorkspaceMemory) -> Self {
        // The generic renderer abbreviates long digests. Memory rejects even
        // 32 hex digits, so never expose a prefix from an unchecked reply.
        let title = if !valid_text(&m.title, false)
            || m.title
                .split(|c: char| !c.is_ascii_hexdigit())
                .any(|s| s.len() >= 32)
        {
            "[redacted]".into()
        } else {
            display::field(m.title)
        };
        Self {
            id: m.id,
            title,
            pinned: m.pinned,
            enabled: m.enabled,
        }
    }
}

impl Note {
    fn row(&self, out: &mut dyn Write) -> Result<()> {
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            self.id,
            self.pinned,
            self.enabled,
            display::clip(&self.title, 48)
        )?;
        Ok(())
    }
}
