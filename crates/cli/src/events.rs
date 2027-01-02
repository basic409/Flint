//! Demand-driven journal reads. Never send a control or a prompt on reconnect.
use super::{
    LocalHistoryClient, LocalHistoryEndpoint, LocalIpcError, Result, display, line,
    sessions::Catalog,
};
use flint_protocol::{
    EventDelta, EventPage, EventQuery, Payload, SessionCursor, Subscribe, TaskState, WireU64,
};
use std::{io::Write, process::ExitCode, thread, time::Duration};

type ReadResult<T> = std::result::Result<T, LocalIpcError>;

/// Sessions.after precedes the latest turn, not necessarily the journal head.
pub(super) fn sync(client: &mut LocalHistoryClient, id: &str) -> ReadResult<WireU64> {
    for archived in [false, true] {
        let mut catalog = Catalog::new(archived);
        while let Some(page) = catalog.next(client)? {
            if let Some(chat) = page.sessions.iter().find(|s| s.session_id == id) {
                return Ok(chat.after);
            }
        }
    }
    Err(LocalIpcError::Backend(
        flint_protocol::BackendError::Rejected {
            reason: "会话不存在".into(),
        },
    ))
}

fn read(client: &mut LocalHistoryClient, request: &impl serde::Serialize) -> ReadResult<EventPage> {
    let bytes = serde_json::to_vec(request).map_err(|_| LocalIpcError::InvalidFrame)?;
    serde_json::from_slice(&client.query(&bytes)?).map_err(|_| LocalIpcError::InvalidFrame)
}

/// Strip only an already acknowledged prefix. Never advance across a gap.
fn contiguous(page: &mut EventPage, id: &str, after: WireU64) -> ReadResult<bool> {
    if page.head < after
        || page
            .events
            .iter()
            .any(|e| e.session_id != id || e.sequence > page.head)
    {
        return Err(LocalIpcError::InvalidFrame);
    }
    let old = page
        .events
        .iter()
        .take_while(|e| e.sequence <= after)
        .count();
    page.events.drain(..old);
    let mut sequence = after.0;
    for event in &page.events {
        if sequence.checked_add(1) != Some(event.sequence.0) {
            return Ok(false);
        }
        sequence = event.sequence.0;
    }
    Ok(!page.events.is_empty() || page.head == after)
}

pub(super) fn page(
    client: &mut LocalHistoryClient,
    id: &str,
    after: WireU64,
) -> ReadResult<EventPage> {
    read_page(client, id, after, 32)
}

fn read_page(
    client: &mut LocalHistoryClient,
    id: &str,
    after: WireU64,
    limit: u32,
) -> ReadResult<EventPage> {
    let mut page = read(
        client,
        &EventQuery {
            session_id: id.into(),
            after,
            limit,
        },
    )?;
    if !contiguous(&mut page, id, after)? || page.events.len() > limit as usize {
        return Err(LocalIpcError::InvalidFrame);
    }
    Ok(page)
}

/// Freeze the head on the first read and seek directly to it. Never replay
/// the whole journal for a list row, even if a new turn is streaming.
pub(super) fn updated_at(
    client: &mut LocalHistoryClient,
    chat: &flint_protocol::ChatSession,
) -> ReadResult<Option<u64>> {
    let first = read_page(client, &chat.session_id, chat.after, 1)?;
    let Some(event) = first.events.first() else {
        return if first.head.0 == 0 {
            Ok(None)
        } else {
            Err(LocalIpcError::InvalidFrame)
        };
    };
    if event.sequence == first.head {
        return Ok(Some(event.timestamp.0));
    }
    let last = read_page(client, &chat.session_id, WireU64(first.head.0 - 1), 1)?;
    let event = last
        .events
        .first()
        .filter(|event| event.sequence == first.head)
        .ok_or(LocalIpcError::InvalidFrame)?;
    Ok(Some(event.timestamp.0))
}

fn next(client: &mut LocalHistoryClient, request: &Subscribe) -> ReadResult<EventPage> {
    let id = &request.cursor.session_id;
    let after = request.cursor.after.unwrap_or(WireU64(0));
    let mut result = read(client, request)?;
    if !contiguous(&mut result, id, after)? {
        return page(client, id, after);
    }
    Ok(result)
}

fn reconnect(endpoint: &LocalHistoryEndpoint, id: &str) -> ReadResult<LocalHistoryClient> {
    let mut client = LocalHistoryClient::connect(endpoint)?;
    sync(&mut client, id)?;
    Ok(client)
}

fn disconnected(err: &LocalIpcError) -> bool {
    matches!(err, LocalIpcError::Io(_) | LocalIpcError::Closed)
}

pub(super) fn follow(
    endpoint: &LocalHistoryEndpoint,
    client: LocalHistoryClient,
    id: &str,
    after: WireU64,
    task: Option<&str>,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    follow_with(endpoint, client, id, after, task, |event| line(out, event))
}

fn follow_with(
    endpoint: &LocalHistoryEndpoint,
    mut client: LocalHistoryClient,
    id: &str,
    after: WireU64,
    task: Option<&str>,
    mut emit: impl FnMut(&EventDelta) -> Result<()>,
) -> Result<ExitCode> {
    let mut request = Subscribe {
        cursor: SessionCursor {
            session_id: id.into(),
            after: Some(after),
        },
    };
    loop {
        let mut response = next(&mut client, &request);
        for delay in [100, 300, 900] {
            if !response.as_ref().is_err_and(disconnected) {
                break;
            }
            thread::sleep(Duration::from_millis(delay));
            response = reconnect(endpoint, id).and_then(|fresh| {
                client = fresh;
                next(&mut client, &request)
            });
        }
        for event in response?.events {
            if task.is_none_or(|wanted| wanted == event.task_id) {
                emit(&event)?;
                if task.is_some()
                    && let Payload::TaskStateChanged { state } = event.payload
                {
                    match state {
                        TaskState::Completed => return Ok(ExitCode::SUCCESS),
                        TaskState::Failed | TaskState::Cancelled | TaskState::BudgetExceeded => {
                            return Ok(ExitCode::FAILURE);
                        }
                        _ => {}
                    }
                }
            }
            request.cursor.after = Some(event.sequence);
        }
    }
}

/// Stream only assistant text to stdout. Task state and approval information stay on stderr.
pub(super) fn follow_text(
    endpoint: &LocalHistoryEndpoint,
    client: LocalHistoryClient,
    id: &str,
    after: WireU64,
    task: Option<&str>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<ExitCode> {
    follow_with(endpoint, client, id, after, task, |event| {
        render_text(&event.payload, out, err)
    })
}

fn render_text(payload: &Payload, out: &mut dyn Write, err: &mut dyn Write) -> Result<()> {
    match payload {
        Payload::TextDelta { text } => {
            out.write_all(text.as_bytes())?;
            out.flush()?;
            return Ok(());
        }
        Payload::ToolStarted { detail, .. } => {
            let detail = detail.as_deref().unwrap_or_default().trim();
            if detail.is_empty() {
                writeln!(err, "[tool]")?;
            } else {
                let clean = detail.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
                writeln!(err, "[tool] {}", display::plain(&clean))?;
            }
        }
        Payload::ApprovalRequested {
            operation,
            target,
            risk,
            request_id,
            ..
        } => writeln!(
            err,
            "[approval required] request={} operation={} target={} risk={}",
            display::plain(request_id),
            display::plain(operation),
            display::plain(target),
            display::plain(risk)
        )?,
        Payload::TaskStateChanged { state } => writeln!(err, "[task state] {state:?}")?,
        Payload::Error { message, .. } => {
            writeln!(err, "[task error] {}", display::plain(message))?
        }
        _ => return Ok(()),
    }
    err.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_stream_keeps_clean_tool_detail_on_stderr() -> Result<()> {
        let mut out = Vec::new();
        let mut err = Vec::new();
        for detail in [
            Some(r"\\?\C:\src\示例.rs #L4+"),
            Some(r"query in \\?\UNC\host\share"),
            None,
            Some(" "),
            Some("line\nnext\u{1b}"),
            Some(concat!("pass", "word")),
        ] {
            render_text(
                &Payload::ToolStarted {
                    call_id: "step".into(),
                    tool: "read_file".into(),
                    detail: detail.map(str::to_owned),
                },
                &mut out,
                &mut err,
            )?;
        }
        render_text(
            &Payload::TextDelta {
                text: "答复".into(),
            },
            &mut out,
            &mut err,
        )?;
        assert_eq!(out, "答复".as_bytes());
        assert_eq!(
            String::from_utf8(err)?,
            concat!(
                "[tool] C:\\src\\示例.rs #L4+\n[tool] query in \\\\host\\share\n",
                "[tool]\n[tool]\n[tool] line next \n[tool] [redacted]\n",
            )
        );
        Ok(())
    }

    #[test]
    fn replay_rejects_foreign_events_and_never_acknowledges_holes() -> ReadResult<()> {
        let base = 1_u64 << 53;
        let event = |n| EventDelta {
            event_id: format!("e{n}"),
            session_id: "chat-1".into(),
            task_id: "t".into(),
            turn_id: "t".into(),
            sequence: WireU64(base + n),
            timestamp: WireU64(0),
            payload: Payload::TextDelta { text: "字".into() },
        };
        let mut page = EventPage {
            follow_up_queue: None,
            head: WireU64(base + 3),
            events: vec![event(0), event(1), event(2)],
        };
        assert!(contiguous(&mut page, "chat-1", WireU64(base))?);
        assert_eq!(page.events, [event(1), event(2)]);
        page.events = vec![event(1), event(3)];
        assert!(!contiguous(&mut page, "chat-1", WireU64(base))?);
        assert!(contiguous(&mut page, "chat-2", WireU64(base)).is_err());
        page.events.clear();
        assert!(!contiguous(&mut page, "chat-1", WireU64(base))?);
        assert!(contiguous(&mut page, "chat-1", WireU64(base + 3))?);
        assert!(contiguous(&mut page, "chat-1", WireU64(base + 4)).is_err());
        Ok(())
    }
}
