//! Read-only session views. The catalog cursor is an opaque ID, not a time.
use super::{
    ARGUMENT, Command, HistoryQuery, LocalHistoryClient, LocalIpcError, MISSING, Reply, Result,
    display, events, failure, history_page, line, next_cursor, positive,
};
use flint_protocol::{AgentMode, AskState, BackendError, ChatSession, HistoryPage, Workspace};
use serde::Serialize;
use std::{cmp::Reverse, collections::HashSet, io::Write};

pub(super) struct Catalog {
    archived: bool,
    before: Option<u32>,
    seen: HashSet<u32>,
    done: bool,
}

pub(super) struct Page {
    pub sessions: Vec<ChatSession>,
    pub workspaces: Option<Vec<Workspace>>,
}

impl Catalog {
    pub fn new(archived: bool) -> Self {
        Self {
            archived,
            before: None,
            seen: HashSet::new(),
            done: false,
        }
    }

    pub fn next(
        &mut self,
        client: &mut LocalHistoryClient,
    ) -> std::result::Result<Option<Page>, LocalIpcError> {
        if self.done {
            return Ok(None);
        }
        let Reply::Sessions {
            sessions,
            workspaces,
            next_before,
            ..
        } = client.command(&Command::Sessions {
            before: self.before,
            archived: self.archived.then_some(true),
        })?
        else {
            return Err(LocalIpcError::InvalidFrame);
        };
        // A pin change can cross numeric ID boundaries. Detect cycles, not magnitude.
        if let Some(next) = next_before
            && (next == 0 || !self.seen.insert(next))
        {
            return Err(LocalIpcError::InvalidFrame);
        }
        self.before = next_before;
        self.done = next_before.is_none();
        Ok(Some(Page {
            sessions,
            workspaces,
        }))
    }
}

pub(super) struct List {
    workspace: Option<u32>,
    limit: usize,
    archived: bool,
    json: bool,
}

pub(super) fn parse_list(args: &[&str]) -> Option<List> {
    let (mut workspace, mut limit) = (None, None);
    let (mut archived, mut json) = (false, false);
    let mut args = args.iter().copied();
    while let Some(flag) = args.next() {
        match flag {
            "--workspace" if workspace.is_none() => workspace = Some(positive(args.next()?)?),
            "--limit" if limit.is_none() => limit = Some(positive(args.next()?)? as usize),
            "--archived" if !archived => archived = true,
            "--json" if !json => json = true,
            _ => return None,
        }
    }
    Some(List {
        workspace,
        limit: limit.unwrap_or(20),
        archived,
        json,
    })
}

#[derive(Serialize)]
struct Session {
    session_id: String,
    title: String,
    mode: &'static str,
    workspace_id: Option<u32>,
    pinned: bool,
    archived: bool,
    planner: bool,
    updated_at_ms: Option<u64>,
}

impl Session {
    fn read(client: &mut LocalHistoryClient, chat: ChatSession) -> Result<Self> {
        let updated_at_ms = events::updated_at(client, &chat)?;
        let mode = if chat.cli == Some(true) {
            "cli"
        } else if chat.workspace_id.is_none() {
            "ask"
        } else {
            match chat.mode.unwrap_or(AgentMode::SandboxAuto) {
                AgentMode::Ask => "ask",
                AgentMode::Plan => "plan",
                AgentMode::SandboxAuto => "sandbox-auto",
                AgentMode::FullAuto => "full-auto",
            }
        };
        Ok(Self {
            session_id: chat.session_id,
            title: field(chat.label),
            mode,
            workspace_id: chat.workspace_id,
            pinned: chat.pinned.unwrap_or(false),
            archived: chat.archived.unwrap_or(false),
            planner: chat.planner.unwrap_or(false),
            updated_at_ms,
        })
    }
}

// Redact the complete field first. Truncating before checking could split a marker.
fn field(text: String) -> String {
    let mut value = serde_json::Value::String(text);
    display::redact_export(&mut value);
    value
        .as_str()
        .unwrap_or_default()
        .replace(['\n', '\t'], " ")
}

fn clip(text: &str, width: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(width) else {
        return text.to_owned();
    };
    format!("{}…", &text[..end])
}

// Unix milliseconds in UTC. Bound the calendar range before doing arithmetic.
fn utc(ms: Option<u64>) -> String {
    let Some(ms) = ms.filter(|&ms| ms < 253_402_300_800_000) else {
        return "暂无".into();
    };
    let seconds = ms / 1000;
    let mut days = seconds / 86_400;
    let mut year = 1970 + 400 * (days / 146_097);
    days %= 146_097;
    let leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    loop {
        let length = if leap(year) { 366 } else { 365 };
        if days < length {
            break;
        }
        days -= length;
        year += 1;
    }
    let mut month = 1;
    for length in [
        31,
        28 + u64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    format!(
        "{year}-{month:02}-{:02} {:02}:{:02}:{:02}",
        days + 1,
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

pub(super) fn list(
    client: &mut LocalHistoryClient,
    options: List,
    out: &mut dyn Write,
) -> Result<()> {
    let mut catalog = Catalog::new(options.archived);
    let mut rows = Vec::new();
    let mut count = 0usize;
    let trim = |rows: &mut Vec<Session>| {
        // Preserve the owner's order for ties and undated sessions.
        rows.sort_by_key(|row| Reverse(row.updated_at_ms));
        rows.truncate(options.limit);
    };
    while let Some(page) = catalog.next(client)? {
        if let Some(id) = options.workspace
            && !page
                .workspaces
                .ok_or(LocalIpcError::InvalidFrame)?
                .iter()
                .any(|w| w.workspace_id == id)
        {
            return Err(failure(
                MISSING,
                "工作区不存在，请运行 flint workspaces 核对 ID",
            ));
        }
        for chat in page.sessions {
            if options.workspace.is_some() && chat.workspace_id != options.workspace {
                continue;
            }
            rows.push(Session::read(client, chat)?);
            count += 1;
            // Do not allocate based on the user-supplied limit.
            if rows.len() >= options.limit.saturating_mul(2) {
                trim(&mut rows);
            }
        }
    }
    trim(&mut rows);
    if options.json {
        #[derive(Serialize)]
        struct Report {
            ok: bool,
            sessions: Vec<Session>,
            total: usize,
        }
        return line(
            out,
            &Report {
                ok: true,
                sessions: rows,
                total: count,
            },
        );
    }
    writeln!(
        out,
        "{:<16} {:<13} {:<20} 标题",
        "ID", "MODE", "UPDATED (UTC)"
    )?;
    for row in &rows {
        writeln!(
            out,
            "{:<16} {:<13} {:<20} {}",
            clip(&display::plain(&row.session_id), 12),
            row.mode,
            utc(row.updated_at_ms),
            clip(&row.title, 48)
        )?;
    }
    if count == 0 {
        writeln!(out, "暂无会话")?;
    } else if count > rows.len() {
        writeln!(
            out,
            "显示 {} / {count} 条，可用 --limit 查看更多",
            rows.len()
        )?;
    }
    Ok(out.flush()?)
}

fn resolve(client: &mut LocalHistoryClient, prefix: &str) -> Result<ChatSession> {
    let mut candidate: Option<ChatSession> = None;
    let mut ambiguous = false;
    for archived in [false, true] {
        let mut catalog = Catalog::new(archived);
        while let Some(page) = catalog.next(client)? {
            for chat in page.sessions {
                if chat.session_id == prefix {
                    return Ok(chat);
                }
                if chat.session_id.starts_with(prefix) {
                    if let Some(first) = &candidate {
                        ambiguous |= first.session_id != chat.session_id;
                    } else {
                        candidate = Some(chat);
                    }
                }
            }
        }
    }
    if ambiguous {
        return Err(failure(
            ARGUMENT,
            "会话 ID 前缀有歧义，请运行 flint sessions list 并使用完整 ID（归档加 --archived）",
        ));
    }
    candidate.ok_or_else(|| {
        failure(
            MISSING,
            "会话不存在，请运行 flint sessions list 核对 ID（归档加 --archived）",
        )
    })
}

#[derive(Serialize)]
struct Turn {
    number: u32,
    state: Option<AskState>,
    user: String,
    assistant: String,
    artifacts: usize,
}

// Large turns may exceed the owner's byte budget even below the row limit.
// Only retry that specific read rejection, with a strictly smaller page.
fn recent_turns(
    id: &str,
    mut fetch: impl FnMut(&HistoryQuery) -> Result<HistoryPage>,
) -> Result<(Vec<Turn>, Option<u32>)> {
    const RECENT: u32 = 20;
    let mut query = HistoryQuery {
        session_id: id.into(),
        before: None,
        limit: RECENT,
    };
    let mut turns = Vec::new();
    loop {
        let page = match fetch(&query) {
            Err(e)
                if query.limit > 1
                    && matches!(
                        e.downcast_ref::<LocalIpcError>(),
                        Some(LocalIpcError::Backend(BackendError::Rejected { reason }))
                            if reason == "history page too large; request fewer turns"
                    ) =>
            {
                query.limit /= 2;
                continue;
            }
            result => result?,
        };
        let mut last = query.before;
        for turn in page.turns {
            last = Some(next_cursor(last, turn.number)?);
            turns.push(Turn {
                number: turn.number,
                state: turn.ask_state,
                user: clip(&field(turn.user_text), 120),
                assistant: clip(&field(turn.assistant_text), 120),
                artifacts: turn.artifacts.len(),
            });
        }
        if page.next_before.is_some() && (page.next_before != last || last == query.before) {
            return Err(LocalIpcError::InvalidFrame.into());
        }
        if page.next_before.is_none() || turns.len() == RECENT as usize {
            return Ok((turns, page.next_before));
        }
        query.before = page.next_before;
        query.limit = query.limit.min(RECENT - turns.len() as u32);
    }
}

#[derive(Serialize)]
struct Change {
    number: u32,
    path: String,
    undone: bool,
}

fn changes(client: &mut LocalHistoryClient, id: &str) -> Result<Vec<Change>> {
    let mut before = None;
    let mut changes = Vec::new();
    loop {
        let Reply::Changes {
            files, next_before, ..
        } = client.command(&Command::Changes {
            session_id: id.into(),
            before,
        })?
        else {
            return Err(LocalIpcError::InvalidFrame.into());
        };
        for file in files {
            changes.push(Change {
                number: file.number,
                path: field(file.path),
                undone: file.undone,
            });
        }
        let Some(next) = next_before else {
            return Ok(changes);
        };
        before = Some(next_cursor(before, next)?);
    }
}

pub(super) fn show(
    client: &mut LocalHistoryClient,
    prefix: &str,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let chat = resolve(client, prefix)?;
    let session = Session::read(client, chat)?;
    let (turns, next_before) =
        recent_turns(&session.session_id, |query| history_page(client, query))?;
    let changed_files = changes(client, &session.session_id)?;
    if json {
        #[derive(Serialize)]
        struct Report {
            ok: bool,
            session: Session,
            turns: Vec<Turn>,
            next_before: Option<u32>,
            changed_files: Vec<Change>,
        }
        return line(
            out,
            &Report {
                ok: true,
                session,
                turns,
                next_before,
                changed_files,
            },
        );
    }
    writeln!(out, "{}  {}", session.session_id, session.title)?;
    writeln!(
        out,
        "工作区 {}  模式 {}  {}{}{}  更新（UTC）{}",
        session
            .workspace_id
            .map_or_else(|| "无".into(), |n| n.to_string()),
        session.mode,
        if session.archived {
            "已归档"
        } else {
            "活动"
        },
        if session.pinned { "  置顶" } else { "" },
        if session.planner { "  编排" } else { "" },
        utc(session.updated_at_ms)
    )?;
    writeln!(out, "\n最近轮次（{}）", turns.len())?;
    for turn in turns {
        let state = turn.state.map_or_else(|| "—".into(), |s| format!("{s:?}"));
        writeln!(
            out,
            "#{}  {state}  用户 {}\n    助手 {}",
            turn.number, turn.user, turn.assistant
        )?;
    }
    if let Some(before) = next_before {
        writeln!(
            out,
            "更早记录请运行 flint history {} --before {before}",
            session.session_id
        )?;
    }
    writeln!(out, "\n变更文件（{}）", changed_files.len())?;
    for file in changed_files {
        writeln!(
            out,
            "#{}  {}{}",
            file.number,
            clip(&file.path, 160),
            if file.undone { "（已撤销）" } else { "" }
        )?;
    }
    Ok(out.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_protocol::HistoryTurn;

    #[test]
    fn calendar_is_utc_and_bounds_out_of_range_clocks() {
        assert_eq!(utc(None), "暂无");
        assert_eq!(utc(Some(0)), "1970-01-01 00:00:00");
        assert_eq!(utc(Some(951_782_400_000)), "2000-02-29 00:00:00");
        assert_eq!(utc(Some(4_107_542_400_000)), "2100-03-01 00:00:00");
        assert_eq!(utc(Some(253_402_300_799_999)), "9999-12-31 23:59:59");
        assert_eq!(utc(Some(u64::MAX)), "暂无");
    }

    #[test]
    fn large_turns_reduce_page_size_and_redact_before_clipping() -> Result<()> {
        let mut limits = Vec::new();
        let (turns, next) = recent_turns("chat-1", |query| {
            limits.push(query.limit);
            if query.limit > 5 {
                return Err(LocalIpcError::Backend(BackendError::Rejected {
                    reason: "history page too large; request fewer turns".into(),
                })
                .into());
            }
            let start = query.before.unwrap_or(31);
            let turns = (1..=query.limit)
                .map(|offset| HistoryTurn {
                    number: start - offset,
                    user_text: format!("{}{}", "字".repeat(119), concat!("pass", "word")),
                    assistant_text: format!("{}🦀\n尾部", "测".repeat(119)),
                    ask_state: None,
                    task_id: None,
                    turn_id: None,
                    artifacts: Vec::new(),
                })
                .collect();
            Ok(HistoryPage {
                session_id: query.session_id.clone(),
                turns,
                next_before: Some(start - query.limit),
            })
        })?;
        assert_eq!(limits, [20, 10, 5, 5, 5, 5]);
        assert_eq!(next, Some(11));
        assert_eq!(turns.len(), 20);
        assert_eq!(turns[0].number, 30);
        assert_eq!(turns[19].number, 11);
        assert_eq!(turns[0].user, "[redacted]");
        assert_eq!(turns[0].assistant, format!("{}🦀…", "测".repeat(119)));
        Ok(())
    }
}
