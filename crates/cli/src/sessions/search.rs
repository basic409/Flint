use super::{Filters, chat_number, clip, field, filters, tags, utc};
use crate::{
    ARGUMENT, Command, LocalHistoryClient, LocalIpcError, MISSING, Reply, Result, failure, line,
    positive, project,
};
use flint_protocol::{BackendError, SessionSearchHit, WireU64};
use serde::Serialize;
use std::{
    collections::{HashMap, hash_map::Entry},
    io::Write,
};

const MAX_HITS: u32 = 100;
const PREVIEW_WIDTH: usize = 48;

pub(crate) struct Search<'a> {
    query: &'a str,
    filters: Filters<&'a str>,
}

pub(crate) fn parse_search<'a>(query: &'a str, args: &[&'a str]) -> Option<Search<'a>> {
    let filters = filters(args, project::workspace_selector)?;
    if query.starts_with("--")
        || query.len() > 256
        || query.contains('\0')
        || !query.chars().any(char::is_alphanumeric)
        || filters.limit > MAX_HITS as usize
    {
        return None;
    }
    Some(Search { query, filters })
}

#[derive(Serialize)]
struct Hit {
    session_id: String,
    workspace_id: Option<u32>,
    title: String,
    tags: Vec<String>,
    snippet: String,
    #[serde(skip)]
    preview_start: usize,
    turn_no: u32,
    match_offset: u32,
    updated_at_ms: Option<u64>,
    pinned: bool,
    archived: bool,
}

impl Hit {
    fn read(hit: SessionSearchHit, updated_at_ms: Option<u64>) -> Self {
        // Use the highlight only to locate the table preview. Both formats
        // must take their text from the fully checked, unmarked excerpt.
        let flatten = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let snippet = field(hit.snippet.replace(['\x02', '\x03'], ""));
        let snippet = clip(&flatten(&snippet), 264);
        let preview_start = hit
            .snippet
            .split_once('\x02')
            .filter(|_| snippet.chars().map(cells).sum::<usize>() > PREVIEW_WIDTH)
            .map(|(before, _)| flatten(&field(before.to_owned())))
            .filter(|before| snippet.starts_with(before))
            .and_then(|before| before.char_indices().rev().nth(9).map(|(i, _)| i))
            .unwrap_or(0);
        Self {
            session_id: hit.session_id,
            workspace_id: hit.workspace_id,
            title: clip(&field(hit.title), 256),
            tags: tags::display(hit.tags),
            snippet,
            preview_start,
            turn_no: hit.turn_no,
            match_offset: hit.match_offset,
            updated_at_ms,
            pinned: hit.pinned,
            archived: hit.archived,
        }
    }
}

#[derive(Serialize)]
struct Report {
    ok: bool,
    results: Vec<Hit>,
    truncated: bool,
    #[serde(skip)]
    limited: bool,
}

// Rust's format widths count characters. Allow two terminal cells for
// common CJK and full-width characters, including the missing date "暂无".
fn cells(c: char) -> usize {
    match c as u32 {
        0x1100..=0x115f
        | 0x2e80..=0xa4cf
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe10..=0xfe6f
        | 0xff01..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f300..=0x1faff
        | 0x20000..=0x323af => 2,
        _ => 1,
    }
}

fn column(text: &str, width: usize) -> String {
    let mut remaining = width;
    let mut out = String::new();
    for (i, c) in text.char_indices() {
        let size = cells(c);
        if size > remaining || (size == remaining && i + c.len_utf8() < text.len()) {
            out.push('…');
            remaining -= 1;
            break;
        }
        out.push(c);
        remaining -= size;
    }
    out.extend(std::iter::repeat_n(' ', remaining));
    out
}

impl Report {
    fn read(
        hits: Vec<SessionSearchHit>,
        archived: bool,
        limit: usize,
        mut updated_at: impl FnMut(&str) -> Result<Option<u64>>,
    ) -> Result<Self> {
        // SearchSessions has no archive predicate or cursor. Filter the full
        // window before applying the requested limit and disclose saturation.
        let saturated = hits.len() >= MAX_HITS as usize;
        let mut matches = hits.into_iter().filter(|hit| hit.archived == archived);
        // The index's updated_at is a catalog ordering counter. Look up the
        // latest event time only once per displayed session, as in list/show.
        let mut times = HashMap::new();
        let mut results = Vec::new();
        for hit in matches.by_ref().take(limit) {
            let id = chat_number(&hit.session_id).ok_or(LocalIpcError::InvalidFrame)?;
            let time = match times.entry(id) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => *entry.insert(updated_at(&hit.session_id)?),
            };
            results.push(Hit::read(hit, time));
        }
        let limited = matches.next().is_some();
        Ok(Self {
            ok: true,
            results,
            truncated: saturated || limited,
            limited,
        })
    }

    fn table(&self, out: &mut dyn Write) -> Result<()> {
        writeln!(
            out,
            "{:<16} {:<10} {:<20} {} | {} | 命中片段",
            "ID",
            "WORKSPACE",
            "UPDATED (UTC)",
            column("标签", 16),
            column("标题", 24)
        )?;
        for hit in &self.results {
            let preview = if hit.preview_start == 0 {
                column(&hit.snippet, PREVIEW_WIDTH)
            } else {
                format!(
                    "…{}",
                    column(&hit.snippet[hit.preview_start..], PREVIEW_WIDTH - 1)
                )
            };
            writeln!(
                out,
                "{:<16} {:<10} {} {} | {} | {}",
                hit.session_id,
                hit.workspace_id
                    .map_or_else(|| "—".into(), |id| id.to_string()),
                column(&utc(hit.updated_at_ms), 20),
                column(&tags::label(&hit.tags), 16),
                column(&hit.title, 24),
                preview.trim_end()
            )?;
        }
        if self.results.is_empty() && !self.truncated {
            writeln!(
                out,
                "未找到匹配的会话，请尝试更短的查询或检查 --archived、--workspace 和 --tag"
            )?;
        }
        if self.limited {
            writeln!(
                out,
                "仅显示前 {} 条，可增大 --limit（最多 100 条）",
                self.results.len()
            )?;
        } else if self.truncated {
            writeln!(
                out,
                "已检索前 100 条命中（含归档），其中 {} 条符合条件。请用更具体的查询、--workspace 或 --tag 缩小范围",
                self.results.len()
            )?;
        }
        Ok(out.flush()?)
    }
}

pub(crate) fn search(
    client: &mut LocalHistoryClient,
    options: Search<'_>,
    out: &mut dyn Write,
) -> Result<()> {
    let filters = options.filters;
    let mut exchange = |cmd: &Command| client.command(cmd);
    let workspace_id = if let Some(selector) = filters.workspace {
        let id = project::workspace_id(&mut exchange, Some(selector))?;
        if positive(selector).is_some()
            && !project::workspaces(&mut exchange)?
                .iter()
                .any(|w| w.workspace_id == id)
        {
            return Err(failure(
                MISSING,
                "工作区不存在，请运行 flint workspaces 核对 ID",
            ));
        }
        Some(id)
    } else {
        None
    };
    let results = match client.command(&Command::SearchSessions {
        query: options.query.into(),
        workspace_id,
        tag: filters.tag,
        pinned_only: false,
        limit: MAX_HITS,
    }) {
        Ok(Reply::SessionSearchResults { results }) => results,
        Ok(_) => return Err(LocalIpcError::InvalidFrame.into()),
        Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
            if reason.starts_with("请输入有效搜索词或标签") =>
        {
            return Err(failure(ARGUMENT, "搜索词或标签无效，请检查长度及敏感内容"));
        }
        Err(error) => return Err(error.into()),
    };
    let report = Report::read(results, filters.archived, filters.limit, |id| {
        Ok(crate::events::updated_at(client, id, WireU64(0))?)
    })?;
    if filters.json {
        line(out, &report)
    } else {
        report.table(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(archived: bool) -> SessionSearchHit {
        SessionSearchHit {
            session_id: "chat-42".into(),
            workspace_id: None,
            title: "标题".into(),
            snippet: "新\x02查\x03询\n结果".into(),
            tags: vec![],
            turn_no: 1,
            match_offset: 1,
            updated_at: WireU64(42),
            archived,
            pinned: false,
        }
    }

    #[test]
    fn search_bounds_utf8_bytes_without_interpreting_fts_syntax() {
        for invalid in [
            "",
            " \t　",
            "\"()*",
            "。！？（）",
            "abc\0def",
            &"a".repeat(257),
        ] {
            assert!(parse_search(invalid, &[]).is_none());
        }
        for limit in ["0", "101", "4294967295", "18446744073709551616"] {
            assert!(parse_search("word", &["--limit", limit]).is_none());
        }
        assert!(parse_search(&"a".repeat(256), &["--limit", "1"]).is_some());
        assert!(parse_search(&"界".repeat(86), &[]).is_none());
        assert!(parse_search(&"界".repeat(85), &["--limit", "100"]).is_some());
        let literal = r#"Alpha " OR * (beta):"#;
        let search = parse_search(literal, &["--tag", " a  b "]).expect("literal FTS query");
        assert_eq!(search.query, literal);
        assert_eq!(search.filters.tag.as_deref(), Some("a b"));
        assert_eq!(search.filters.limit, 20);
    }

    #[test]
    fn redaction_precedes_unicode_clipping_in_both_formats() -> Result<()> {
        let mut raw = hit(false);
        raw.title = "界".repeat(1024);
        raw.snippet = format!("{}pass\x02wo\x03rd", "界".repeat(1024));
        raw.tags = vec!["/private/example".into()];
        let mut reads = 0;
        let report = Report::read(vec![raw, hit(false)], false, 2, |_| {
            reads += 1;
            Ok(Some(1234))
        })?;
        assert_eq!(reads, 1);
        assert_eq!(report.results[1].updated_at_ms, Some(1234));
        assert_eq!(report.results[0].title, format!("{}…", "界".repeat(256)));
        assert_eq!(report.results[0].snippet, "[redacted]");
        assert_eq!(report.results[0].tags, ["[redacted]"]);
        assert_eq!(report.results[1].snippet, "新查询 结果");
        let mut out = Vec::new();
        report.table(&mut out)?;
        let text = String::from_utf8(out)?;
        assert!(text.contains(&format!("{}…", "界".repeat(11))));
        assert!(!text.contains(['\x02', '\x03']) && !text.contains("example"));
        let mut invalid = hit(false);
        invalid.session_id = "chat-1\n".into();
        assert!(Report::read(vec![invalid], false, 1, |_| unreachable!()).is_err());
        Ok(())
    }

    #[test]
    fn both_formats_mask_split_labels_and_clean_excerpts() -> Result<()> {
        let mut raw = hit(false);
        raw.title = "令\u{200b}牌=sample".into();
        raw.snippet = "access-\x02ke\x03y \t= sample".into();
        let report = Report::read(vec![raw], false, 1, |_| Ok(None))?;
        let mut out = Vec::new();
        report.table(&mut out)?;
        for rendered in [String::from_utf8(out)?, serde_json::to_string(&report)?] {
            assert_eq!(rendered.matches("[redacted]").count(), 2);
            assert!(!rendered.contains("sample"));
        }
        Ok(())
    }

    #[test]
    fn table_keeps_the_match_visible_after_long_wide_context() -> Result<()> {
        assert_eq!(column("中文", 4), "中文");
        assert_eq!(column("ab界", 3), "ab…");
        assert_eq!(column("暂无", 6), "暂无  ");
        let mut raw = hit(false);
        raw.snippet = "a short description of \x02检索\x03".into();
        assert_eq!(Hit::read(raw, None).preview_start, 0);
        let mut raw = hit(false);
        raw.snippet = format!("{}\r\n\t \x02检索\x03  结果 ", "前".repeat(80));
        let report = Report::read(vec![raw], false, 1, |_| Ok(None))?;
        let mut out = Vec::new();
        report.table(&mut out)?;
        let table = String::from_utf8(out)?;
        assert!(table.contains("…前前前前前前前前前前 检索 结果"));
        assert_eq!(
            report.results[0].snippet,
            format!("{} 检索 结果", "前".repeat(80))
        );
        Ok(())
    }

    #[test]
    fn full_window_signals_possible_truncation_even_when_all_hits_are_archived() -> Result<()> {
        let report = Report::read(
            (0..MAX_HITS).map(|_| hit(true)).collect(),
            false,
            1,
            |_| unreachable!(),
        )?;
        assert!(report.truncated && report.results.is_empty());
        let mut out = Vec::new();
        report.table(&mut out)?;
        let table = String::from_utf8(out)?;
        assert!(table.contains("前 100 条") && !table.contains("未找到"));
        let report = Report::read(vec![hit(true), hit(false)], false, 1, |_| Ok(None))?;
        assert!(!report.truncated);
        assert_eq!(report.results.len(), 1);
        Ok(())
    }
}
