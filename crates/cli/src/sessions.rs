//! Session views and tags. The catalog cursor is an opaque ID, not a time.
use super::{
    ARGUMENT, Command, HistoryQuery, LocalHistoryClient, LocalIpcError, MISSING, Reply, Result,
    display::{clip, field},
    events, failure, line, next_cursor, positive,
};
use flint_daemon::{ReportChange as Change, ReportPage, ReportTurn as Turn};
use flint_protocol::{AgentMode, BackendError, ChatSession, Workspace};
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap, HashSet},
    io::Write,
};

mod search;
mod tags;
pub(super) use search::{Search, parse_search, search};
pub(super) use tags::{Tag, parse_tag, tag};

pub(super) fn chat_number(id: &str) -> Option<u32> {
    positive(id.strip_prefix("chat-")?)
}

pub(super) fn title(value: &str) -> Option<&str> {
    (!value.trim().is_empty()
        && !value.starts_with("--")
        && value.len() <= 128
        && !value.contains(char::is_control))
    .then(|| value.trim())
}

pub(super) struct Fork<'a> {
    parent: &'a str,
    turn: Option<u32>,
    title: Option<&'a str>,
    json: bool,
}

pub(super) fn parse_fork<'a>(parent: &'a str, mut args: &[&'a str]) -> Option<Fork<'a>> {
    chat_number(parent)?;
    let mut options = Fork {
        parent,
        turn: None,
        title: None,
        json: false,
    };
    while !args.is_empty() {
        args = match args {
            ["--turn", value, tail @ ..] if options.turn.is_none() => {
                options.turn = Some(positive(value)?);
                tail
            }
            ["--title", value, tail @ ..] if options.title.is_none() => {
                options.title = Some(title(value)?);
                tail
            }
            ["--json", tail @ ..] if !options.json => {
                options.json = true;
                tail
            }
            _ => return None,
        };
    }
    Some(options)
}

pub(super) fn fork(
    client: &mut LocalHistoryClient,
    options: Fork<'_>,
    out: &mut dyn Write,
) -> Result<()> {
    let parent = options.parent;
    let reply = client.command(&Command::ForkSession {
        session_id: parent.into(),
        up_to_turn_number: options.turn,
        title: options.title.map(str::to_owned),
    });
    if let Err(LocalIpcError::Backend(BackendError::Rejected { reason })) = &reply
        && reason == "只能从已完成的轮次分叉，请检查轮次号"
    {
        return Err(failure(1, reason.clone()));
    }
    let Reply::Created { session } = reply? else {
        return Err(LocalIpcError::InvalidFrame.into());
    };
    let id = session.session_id;
    let turn = session
        .forked_from_turn
        .ok_or(LocalIpcError::InvalidFrame)?;
    if chat_number(&id).is_none()
        || id == parent
        || session.parent_session_id.as_deref() != Some(parent)
        || turn == 0
        || options.turn.is_some_and(|n| n != turn)
    {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    // Created carries the raw label. Only the report masks configured values.
    // A failed read after the committed fork must not invite a second fork.
    let title = match resolve(client, &id) {
        Ok(chat) if chat.session_id == id && chat.label == session.label => field(chat.label),
        _ => "[redacted]".into(),
    };
    if options.json {
        return line(
            out,
            &serde_json::json!({
                "ok": true, "session_id": id, "parent_session_id": parent, "forked_from_turn": turn, "title": title
            }),
        );
    }
    writeln!(
        out,
        "SESSION_ID\tPARENT_SESSION_ID\tFORKED_FROM_TURN\tTITLE"
    )?;
    writeln!(out, "{id}\t{parent}\t{turn}\t{title}")?;
    Ok(())
}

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
        self.advance(next_before)?;
        Ok(Some(Page {
            sessions,
            workspaces,
        }))
    }

    fn preview(
        &mut self,
        client: &mut LocalHistoryClient,
        workspace: Option<u32>,
    ) -> Result<Option<Vec<ChatSession>>> {
        if self.done {
            return Ok(None);
        }
        // Report pages mask configured keys in titles but omit tags. Join only
        // the owner-checked tags from the same catalog cursor, never its labels.
        let mut page = client.report_sessions(self.before, self.archived, workspace)?;
        if page.items.is_empty() {
            self.advance(page.next_before)?;
            return Ok(Some(page.items));
        }
        let catalog = self.next(client)?.ok_or(LocalIpcError::InvalidFrame)?;
        if page.next_before != self.before {
            return Err(LocalIpcError::InvalidFrame.into());
        }
        let mut tags: HashMap<_, _> = catalog
            .sessions
            .into_iter()
            .map(|chat| (chat.session_id, chat.tags))
            .collect();
        for chat in &mut page.items {
            chat.tags = tags
                .remove(&chat.session_id)
                .ok_or(LocalIpcError::InvalidFrame)?;
        }
        // Only canonical desktop IDs may reach stdout or a diagnostic.
        if page.items.iter().any(|chat| {
            chat_number(&chat.session_id).is_none()
                || chat.archived.unwrap_or(false) != self.archived
                || (workspace.is_some() && chat.workspace_id != workspace)
        }) {
            return Err(LocalIpcError::InvalidFrame.into());
        }
        Ok(Some(page.items))
    }

    fn advance(&mut self, next_before: Option<u32>) -> std::result::Result<(), LocalIpcError> {
        // A pin change can cross numeric ID boundaries. Detect cycles, not magnitude.
        if let Some(next) = next_before
            && (next == 0 || !self.seen.insert(next))
        {
            return Err(LocalIpcError::InvalidFrame);
        }
        self.before = next_before;
        self.done = next_before.is_none();
        Ok(())
    }
}

pub(super) struct Filters<W> {
    workspace: Option<W>,
    tag: Option<String>,
    limit: usize,
    archived: bool,
    json: bool,
}

fn filters<'a, W>(args: &[&'a str], selector: impl Fn(&'a str) -> Option<W>) -> Option<Filters<W>> {
    let (mut workspace, mut limit, mut tag) = (None, None, None);
    let (mut archived, mut json) = (false, false);
    let mut args = args.iter().copied();
    while let Some(flag) = args.next() {
        match flag {
            "--workspace" if workspace.is_none() => workspace = Some(selector(args.next()?)?),
            "--tag" if tag.is_none() => tag = Some(tags::normalize(args.next()?)?),
            "--limit" if limit.is_none() => limit = Some(positive(args.next()?)? as usize),
            "--archived" if !archived => archived = true,
            "--json" if !json => json = true,
            _ => return None,
        }
    }
    Some(Filters {
        workspace,
        tag,
        limit: limit.unwrap_or(20),
        archived,
        json,
    })
}

pub(super) fn parse_list(args: &[&str]) -> Option<Filters<u32>> {
    filters(args, positive)
}

#[derive(Serialize)]
struct Session {
    session_id: String,
    title: String,
    mode: &'static str,
    workspace_id: Option<u32>,
    tags: Vec<String>,
    pinned: bool,
    archived: bool,
    planner: bool,
    updated_at_ms: Option<u64>,
}

impl Session {
    fn read(client: &mut LocalHistoryClient, chat: ChatSession) -> Result<Self> {
        let updated_at_ms = events::updated_at(client, &chat.session_id, chat.after)?;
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
            tags: tags::display(chat.tags.unwrap_or_default()),
            pinned: chat.pinned.unwrap_or(false),
            archived: chat.archived.unwrap_or(false),
            planner: chat.planner.unwrap_or(false),
            updated_at_ms,
        })
    }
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
    options: Filters<u32>,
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
    let tag = options.tag.map(|value| value.to_lowercase());
    while let Some(page) = catalog.preview(client, options.workspace)? {
        for chat in page {
            if let Some(key) = &tag
                && !chat
                    .tags
                    .iter()
                    .flatten()
                    .any(|tag| tag.to_lowercase() == *key)
            {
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
        "{:<16} {:<13} {:<20} 标签 | 标题",
        "ID", "MODE", "UPDATED (UTC)"
    )?;
    for row in &rows {
        writeln!(
            out,
            "{:<16} {:<13} {:<20} {} | {}",
            row.session_id,
            row.mode,
            utc(row.updated_at_ms),
            clip(&tags::label(&row.tags), 32),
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
    let mut matches = BTreeSet::new();
    for archived in [false, true] {
        let mut catalog = Catalog::new(archived);
        while let Some(page) = catalog.preview(client, None)? {
            for chat in page {
                if chat.session_id == prefix {
                    return Ok(chat);
                }
                if chat.session_id.starts_with(prefix) {
                    matches
                        .insert(chat_number(&chat.session_id).ok_or(LocalIpcError::InvalidFrame)?);
                    candidate.get_or_insert(chat);
                }
            }
        }
    }
    if matches.len() > 1 {
        let ids = matches
            .into_iter()
            .map(|n| format!("chat-{n}"))
            .collect::<Vec<_>>()
            .join("、");
        return Err(failure(
            ARGUMENT,
            format!("会话 ID 前缀有歧义，请使用完整 ID。候选（含归档）：{ids}"),
        ));
    }
    candidate.ok_or_else(|| {
        failure(
            MISSING,
            "会话不存在，请运行 flint sessions list 核对 ID（归档加 --archived）",
        )
    })
}

// Large turns may exceed the owner's byte budget even below the row limit.
// Only retry that specific read rejection, with a strictly smaller page.
fn recent_turns(
    id: &str,
    mut fetch: impl FnMut(&HistoryQuery) -> Result<ReportPage<Turn>>,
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
        for turn in page.items {
            last = Some(next_cursor(last, turn.number)?);
            turns.push(Turn {
                user: clip(&field(turn.user), 120),
                assistant: clip(&field(turn.assistant), 120),
                ..turn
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

fn changes(client: &mut LocalHistoryClient, id: &str) -> Result<Vec<Change>> {
    let mut before = None;
    let mut changes = Vec::new();
    loop {
        let page = client.report_changes(id, before)?;
        for file in page.items {
            changes.push(Change {
                path: field(file.path),
                ..file
            });
        }
        let Some(next) = page.next_before else {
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
        recent_turns(&session.session_id, |query| Ok(client.report_turns(query)?))?;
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
    if !session.tags.is_empty() {
        writeln!(out, "标签 {}", tags::label(&session.tags))?;
    }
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

    #[test]
    fn previews_bound_utf8_and_strip_terminal_controls_before_clipping() {
        let head = format!("{}🦀", "界".repeat(47));
        let text = field(format!("{head}{}", "🛠".repeat(4096)));
        assert_eq!(clip(&text, 48), format!("{head}…"));
        assert_eq!(clip(&head, 48), head);
        let controls = field("行\r\n\t\u{1b}[31m字\u{9b}\u{2028}\u{202e}\u{2069}\u{0}".into());
        assert_eq!(controls, "行  [31m字");
        assert_eq!(
            field(concat!("pass", "\u{200b}", "word").into()),
            "[redacted]"
        );
        assert_eq!(
            field(format!("{}{}", "界".repeat(47), concat!("api", "_key"))),
            "[redacted]"
        );
    }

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
                .map(|offset| Turn {
                    number: start - offset,
                    user: format!("{}{}", "字".repeat(119), concat!("pass", "word")),
                    assistant: format!("{}🦀\n尾部", "测".repeat(119)),
                    state: None,
                    artifacts: 0,
                })
                .collect();
            Ok(ReportPage {
                items: turns,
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
