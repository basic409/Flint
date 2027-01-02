use super::{Filters, chat_number, clip, field, filters, tags, utc};
use crate::{
    Command, LocalHistoryClient, LocalIpcError, MISSING, Reply, Result, failure, line, positive,
    project,
};
use flint_protocol::{SessionSearchHit, WireU64};
use serde::Serialize;
use std::{
    collections::{HashMap, hash_map::Entry},
    io::Write,
};

const MAX_HITS: u32 = 100;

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
    turn_no: u32,
    match_offset: u32,
    updated_at_ms: Option<u64>,
    pinned: bool,
    archived: bool,
}

impl Hit {
    fn read(hit: SessionSearchHit, updated_at_ms: Option<u64>) -> Self {
        Self {
            session_id: hit.session_id,
            workspace_id: hit.workspace_id,
            title: clip(&field(hit.title), 256),
            tags: tags::display(hit.tags),
            // Strip the index markers before checking paths and credentials.
            snippet: clip(&field(hit.snippet.replace(['\x02', '\x03'], "")), 264),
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
        Ok(Self {
            ok: true,
            results,
            truncated: saturated || matches.next().is_some(),
        })
    }

    fn table(&self, out: &mut dyn Write) -> Result<()> {
        writeln!(
            out,
            "{:<16} {:<10} {:<20} 标签 | 标题 | 命中片段",
            "ID", "WORKSPACE", "UPDATED (UTC)"
        )?;
        for hit in &self.results {
            writeln!(
                out,
                "{:<16} {:<10} {:<20} {} | {} | {}",
                hit.session_id,
                hit.workspace_id
                    .map_or_else(|| "—".into(), |id| id.to_string()),
                utc(hit.updated_at_ms),
                clip(&tags::label(&hit.tags), 32),
                clip(&hit.title, 48),
                clip(&hit.snippet, 144)
            )?;
        }
        if self.results.is_empty() {
            writeln!(out, "未找到匹配的会话")?;
        }
        if self.truncated {
            writeln!(
                out,
                "仅显示部分结果，请调整 --limit 或缩小搜索范围（最多检索 100 条命中）"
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
    let Reply::SessionSearchResults { results } = client.command(&Command::SearchSessions {
        query: options.query.into(),
        workspace_id,
        tag: filters.tag,
        pinned_only: false,
        limit: MAX_HITS,
    })?
    else {
        return Err(LocalIpcError::InvalidFrame.into());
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
        assert!(text.contains(&format!("{}…", "界".repeat(48))));
        assert!(!text.contains(['\x02', '\x03']) && !text.contains("example"));
        let mut invalid = hit(false);
        invalid.session_id = "chat-1\n".into();
        assert!(Report::read(vec![invalid], false, 1, |_| unreachable!()).is_err());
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
        let report = Report::read(vec![hit(true), hit(false)], false, 1, |_| Ok(None))?;
        assert!(!report.truncated);
        assert_eq!(report.results.len(), 1);
        Ok(())
    }
}
