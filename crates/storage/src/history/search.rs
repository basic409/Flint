//! Desktop-only index. The upper 32 rowid bits identify the chat, the lower
//! 32 bits the turn (zero for its title). Only MATCH candidates join the catalog.
use super::{History, HistoryError, Result, SummaryBatch};
use flint_protocol::{SearchHit, SessionSearchHit, WireU64};
use rusqlite::{Connection, Transaction, functions::FunctionFlags, params};
use std::collections::BTreeSet;

const BREAK: char = '\u{200b}';

// unicode61 groups consecutive Han characters into one word. Insert a tokenizer
// separator at Han boundaries, preserving Latin words, whitespace and punctuation.
fn tokenize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev = false;
    for c in text.chars() {
        let han = matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af);
        if (han || prev) && !out.is_empty() {
            out.push(BREAK);
        }
        out.push(if matches!(c, '\0' | '\x02' | '\x03' | BREAK) {
            ' '
        } else {
            c
        });
        prev = han;
    }
    out
}

// Check whole fields before FTS inserts token boundaries or truncates text.
// Preserve character offsets when a sensitive field precedes a safe hit.
fn index_field(text: &str) -> String {
    if SummaryBatch::sensitive_line(text) {
        return " ".repeat(text.chars().count());
    }
    tokenize(text)
}

fn search_title(title: String) -> String {
    if SummaryBatch::sensitive_line(&title) {
        "已隐藏敏感标题".into()
    } else {
        title
    }
}

pub(super) fn register(db: &Connection) -> Result<()> {
    db.create_scalar_function(
        "flint_words",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| Ok(index_field(ctx.get_raw(0).as_str()?)),
    )?;
    Ok(())
}

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_tags (
            session_id TEXT NOT NULL,
            tag TEXT NOT NULL CHECK(length(trim(tag)) > 0 AND length(tag) <= 24),
            PRIMARY KEY(session_id, tag)
         ) STRICT;
         CREATE INDEX IF NOT EXISTS session_tags_by_tag ON session_tags(tag, session_id);
         CREATE TRIGGER IF NOT EXISTS desktop_session_tags_delete AFTER DELETE ON desktop_sessions
         BEGIN DELETE FROM session_tags WHERE session_id='chat-'||OLD.id; END;",
    )?;
    // The view and its triggers are installed atomically. Older FTS catalogs
    // lack the view and need exactly one backfill, including existing summaries.
    // Keep the view free of connection-local functions: SQLite reparses views
    // on ALTER TABLE even on connections that do not register flint_words.
    if tx.table_exists(None, "desktop_fts")? && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='view' AND name='desktop_search_turns')",
        [], |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS desktop_fts USING fts5(body, tokenize='unicode61');
         DROP TRIGGER IF EXISTS desktop_index_title;
         DROP TRIGGER IF EXISTS desktop_retitle;
         DROP TRIGGER IF EXISTS desktop_unindex;
         DROP TRIGGER IF EXISTS desktop_index_turn;
         DROP TRIGGER IF EXISTS desktop_answer;
         DROP TRIGGER IF EXISTS desktop_summary_insert;
         DROP TRIGGER IF EXISTS desktop_summary_update;
         DROP TRIGGER IF EXISTS desktop_summary_delete;
         DROP VIEW IF EXISTS desktop_search_turns;
         CREATE VIEW desktop_search_turns AS
            SELECT t.session_id,t.turn_no,t.user_text,t.assistant_text,d.body AS summary
            FROM turns t LEFT JOIN desktop_summaries d
              ON d.session_id=t.session_id AND d.through_no=t.turn_no;
         DELETE FROM desktop_fts;
         INSERT INTO desktop_fts(rowid,body)
            SELECT id << 32,flint_words(title) FROM desktop_sessions;
         INSERT INTO desktop_fts(rowid,body)
            SELECT (s.id << 32) | t.turn_no,
                   flint_words(t.user_text) || char(10) || flint_words(t.assistant_text) ||
                   CASE WHEN t.summary IS NULL THEN '' ELSE char(10) || flint_words(t.summary) END
            FROM desktop_sessions s JOIN desktop_search_turns t ON t.session_id='chat-'||s.id;
         CREATE TRIGGER desktop_index_title AFTER INSERT ON desktop_sessions BEGIN
            INSERT INTO desktop_fts(rowid,body) VALUES(NEW.id << 32,flint_words(NEW.title));
         END;
         CREATE TRIGGER desktop_retitle AFTER UPDATE OF title ON desktop_sessions WHEN OLD.title<>NEW.title BEGIN
            UPDATE desktop_fts SET body=flint_words(NEW.title) WHERE rowid=NEW.id << 32;
         END;
         CREATE TRIGGER desktop_unindex AFTER DELETE ON desktop_sessions BEGIN
            DELETE FROM desktop_fts WHERE rowid BETWEEN OLD.id << 32 AND ((OLD.id << 32) | 4294967295);
         END;
         CREATE TRIGGER desktop_index_turn AFTER INSERT ON turns WHEN NEW.session_id GLOB 'chat-*' BEGIN
            INSERT INTO desktop_fts(rowid,body)
            SELECT (id << 32) | NEW.turn_no,flint_words(NEW.user_text) || char(10) || flint_words(NEW.assistant_text)
            FROM desktop_sessions WHERE id=cast(substr(NEW.session_id,6) AS INTEGER) AND NEW.session_id='chat-'||id;
         END;
         CREATE TRIGGER desktop_answer AFTER UPDATE OF user_text,assistant_text ON turns WHEN NEW.session_id GLOB 'chat-*' BEGIN
            UPDATE desktop_fts SET body=(
              SELECT flint_words(user_text) || char(10) || flint_words(assistant_text) ||
                     CASE WHEN summary IS NULL THEN '' ELSE char(10) || flint_words(summary) END
              FROM desktop_search_turns
              WHERE session_id=NEW.session_id AND turn_no=NEW.turn_no)
            WHERE rowid=((cast(substr(NEW.session_id,6) AS INTEGER) << 32) | NEW.turn_no)
              AND NEW.session_id='chat-'||cast(substr(NEW.session_id,6) AS INTEGER);
         END;
         CREATE TRIGGER desktop_summary_insert AFTER INSERT ON desktop_summaries BEGIN
            UPDATE desktop_fts SET body=(
              SELECT flint_words(user_text) || char(10) || flint_words(assistant_text) ||
                     CASE WHEN summary IS NULL THEN '' ELSE char(10) || flint_words(summary) END
              FROM desktop_search_turns
              WHERE session_id=NEW.session_id AND turn_no=NEW.through_no)
            WHERE rowid=(((SELECT id FROM desktop_sessions WHERE 'chat-'||id=NEW.session_id) << 32) | NEW.through_no);
         END;
         CREATE TRIGGER desktop_summary_update AFTER UPDATE OF through_no,body ON desktop_summaries BEGIN
            UPDATE desktop_fts SET body=(
              SELECT flint_words(user_text) || char(10) || flint_words(assistant_text) ||
                     CASE WHEN summary IS NULL THEN '' ELSE char(10) || flint_words(summary) END
              FROM desktop_search_turns
              WHERE session_id=NEW.session_id AND turn_no=(desktop_fts.rowid & 4294967295))
            WHERE rowid IN (
              SELECT (id << 32) | OLD.through_no FROM desktop_sessions WHERE 'chat-'||id=OLD.session_id
              UNION ALL
              SELECT (id << 32) | NEW.through_no FROM desktop_sessions WHERE 'chat-'||id=NEW.session_id
            );
         END;
         CREATE TRIGGER desktop_summary_delete AFTER DELETE ON desktop_summaries BEGIN
            UPDATE desktop_fts SET body=(
              SELECT flint_words(user_text) || char(10) || flint_words(assistant_text) ||
                     CASE WHEN summary IS NULL THEN '' ELSE char(10) || flint_words(summary) END
              FROM desktop_search_turns
              WHERE session_id=OLD.session_id AND turn_no=OLD.through_no)
            WHERE rowid=(((SELECT id FROM desktop_sessions WHERE 'chat-'||id=OLD.session_id) << 32) | OLD.through_no);
         END;")?;
    Ok(())
}

// SQLite bounds snippet tokens, but a single identifier can span megabytes.
fn excerpt(text: &str) -> String {
    let clean = text.replace(BREAK, "");
    let (before, rest) = clean.split_once('\x02').unwrap_or(("", &clean));
    let start = before.char_indices().rev().nth(79).map_or(0, |(i, _)| i);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(&before[start..]);
    if !before.is_empty() || clean.starts_with('\x02') {
        out.push('\x02');
    }
    if let Some((end, _)) = rest.char_indices().nth(180) {
        out.push_str(&rest[..end]);
        if out.rfind('\x02') > out.rfind('\x03') {
            out.push('\x03');
        }
        out.push('…');
    } else {
        out.push_str(rest);
    }
    out
}

impl History {
    fn search_phrase(query: &str, limit: u32) -> Result<String> {
        if !(1..=100).contains(&limit)
            || query.len() > 256
            || query.contains('\0')
            || !query.chars().any(char::is_alphanumeric)
        {
            return Err(HistoryError::Invalid("invalid desktop search"));
        }
        // Treat input as a literal phrase, including FTS operators and quotes.
        Ok(format!(
            "\"{}\"*",
            tokenize(query.trim()).replace('"', "\"\"")
        ))
    }

    pub fn search_history(
        &self,
        query: &str,
        workspace_id: Option<u32>,
        limit: u32,
    ) -> Result<Vec<SearchHit>> {
        let phrase = Self::search_phrase(query, limit)?;
        let mut statement=self.db.prepare_cached(
            "SELECT s.id,s.title,desktop_fts.rowid & 4294967295,
                snippet(desktop_fts,0,char(2),char(3),'…',28)
             FROM desktop_fts JOIN desktop_sessions s ON s.id=((desktop_fts.rowid >> 32) & 4294967295)
             WHERE desktop_fts MATCH ?1 AND (?2 IS NULL OR s.workspace_id=?2)
             ORDER BY rank LIMIT ?3")?;
        let rows = statement.query_map(params![phrase, workspace_id, limit], |row| {
            Ok(SearchHit {
                session_id: format!("chat-{}", row.get::<_, u32>(0)?),
                title: search_title(row.get(1)?),
                turn_no: row.get(2)?,
                snippet: excerpt(&row.get::<_, String>(3)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Search the durable desktop catalog with optional workspace, tag and
    /// favorite filters. Use the first FTS marker for both the excerpt and
    /// the character offset, including for folded or punctuation-rich matches.
    pub fn search_sessions(
        &self,
        query: &str,
        workspace_id: Option<u32>,
        tag: Option<&str>,
        pinned_only: bool,
        limit: u32,
    ) -> Result<Vec<SessionSearchHit>> {
        let phrase = Self::search_phrase(query, limit)?;
        let tag = tag.map(normalize_tag).transpose()?;
        let mut statement = self.db.prepare_cached(
            "SELECT s.id,s.title,desktop_fts.rowid & 4294967295,
                    highlight(desktop_fts,0,char(2),char(3)),
                    s.updated_at,s.workspace_id,s.pinned,s.archived,
                    coalesce((SELECT group_concat(tag,char(31)) FROM session_tags
                              WHERE session_id='chat-'||s.id),'')
             FROM desktop_fts
             JOIN desktop_sessions s ON s.id=((desktop_fts.rowid >> 32) & 4294967295)
             WHERE desktop_fts MATCH ?1
               AND (?2 IS NULL OR s.workspace_id=?2)
               AND (?3 IS NULL OR EXISTS(
                    SELECT 1 FROM session_tags filter_tag
                    WHERE filter_tag.session_id='chat-'||s.id AND filter_tag.tag=?3))
               AND (?4=0 OR s.pinned=1)
             ORDER BY s.updated_at DESC,s.id DESC,desktop_fts.rowid DESC
             LIMIT ?5",
        )?;
        let rows = statement.query_map(
            params![phrase, workspace_id, tag, pinned_only, limit],
            |row| {
                let marked: String = row.get(3)?;
                let offset = marked
                    .chars()
                    .take_while(|&c| c != '\x02')
                    .filter(|&c| c != BREAK)
                    .count() as u32;
                let updated: i64 = row.get(4)?;
                let updated_at = u64::try_from(updated)
                    .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(4, updated))?;
                Ok(SessionSearchHit {
                    session_id: format!("chat-{}", row.get::<_, u32>(0)?),
                    title: search_title(row.get(1)?),
                    turn_no: row.get(2)?,
                    snippet: excerpt(&marked),
                    match_offset: offset,
                    updated_at: WireU64(updated_at),
                    workspace_id: row.get(5)?,
                    pinned: row.get(6)?,
                    archived: row.get(7)?,
                    tags: decode_tags(&row.get::<_, String>(8)?),
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_session_tags(&self, session_id: &str, tags: &[String]) -> Result<()> {
        let Some(id) = session_id
            .strip_prefix("chat-")
            .and_then(|value| value.parse::<u32>().ok())
        else {
            return Err(HistoryError::Invalid("invalid session ID"));
        };
        if session_id != format!("chat-{id}") {
            return Err(HistoryError::Invalid("invalid session tags"));
        }
        let normalized = tags
            .iter()
            .map(|tag| normalize_tag(tag))
            .collect::<Result<BTreeSet<_>>>()?;
        if normalized.len() > 8 {
            return Err(HistoryError::Invalid("invalid session tags"));
        }
        let tx = self.db.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_sessions WHERE id=?1)",
            [id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(HistoryError::Invalid("unknown desktop record"));
        }
        tx.execute("DELETE FROM session_tags WHERE session_id=?1", [session_id])?;
        for tag in normalized {
            tx.execute(
                "INSERT INTO session_tags(session_id,tag) VALUES(?1,?2)",
                params![session_id, tag],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_all_tags(&self, workspace_id: Option<u32>) -> Result<Vec<String>> {
        let mut statement = self.db.prepare_cached(
            "SELECT DISTINCT st.tag FROM session_tags st
             JOIN desktop_sessions s ON s.id=cast(substr(st.session_id,6) AS INTEGER)
             WHERE (?1 IS NULL OR s.workspace_id=?1)
             ORDER BY lower(st.tag),st.tag",
        )?;
        let rows = statement.query_map([workspace_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn normalize_tag(value: &str) -> Result<String> {
    if value.chars().any(char::is_control) {
        return Err(HistoryError::Invalid("invalid session tag"));
    }
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || normalized.chars().count() > 24 {
        return Err(HistoryError::Invalid("invalid session tag"));
    }
    Ok(normalized)
}

pub(super) fn decode_tags(value: &str) -> Vec<String> {
    if value.is_empty() {
        Vec::new()
    } else {
        value.split('\x1f').map(str::to_owned).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_backfill_and_incremental_chinese_search_are_scoped_and_atomic() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = History::open(temp.path())?;
        let batch = db.begin()?;
        batch.add_turn("chat-1", 1, "旧项目标题", "正文包含连续中文检索示例")?;
        batch.commit()?;
        db.db.execute_batch("CREATE TABLE desktop_sessions(id INTEGER PRIMARY KEY) STRICT; INSERT INTO desktop_sessions VALUES (1)")?;
        db.init_desktop()?;
        db.init_desktop()?;
        let hits = db.search_history("中文检", None, 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].turn_no, 1);
        assert!(
            hits[0].snippet.contains("\x02中文检\x03"),
            "{}",
            hits[0].snippet
        );
        let ws = db.add_workspace("local", "project")?.workspace_id;
        db.create_chat_in(Some(ws))?;
        db.rename_session(2, "中文项目")?;
        let batch = db.begin()?;
        batch.add_turn("chat-2", 1, "重启问题", "")?;
        batch.commit()?;
        let titles = db.search_history("中", Some(ws), 10)?;
        assert_eq!(titles.len(), 1);
        assert_eq!(titles[0].turn_no, 0);
        assert_eq!(titles[0].session_id, "chat-2");
        db.rename_session(2, "新标题")?;
        assert!(db.search_history("中文", Some(ws), 10)?.is_empty());
        db.db.execute(
            "UPDATE turns SET assistant_text='答复中文 TestCase' WHERE session_id='chat-2'",
            [],
        )?;
        assert_eq!(db.search_history("test", Some(ws), 10)?.len(), 1);
        assert_eq!(db.search_history("中文", None, 1)?.len(), 1);
        assert_eq!(db.search_history("中文", None, 10)?.len(), 2);
        assert!(db.search_history("中文\" OR \"旧", None, 10)?.is_empty());
        for bad in ["", " ", "*", "abc\0"] {
            assert!(db.search_history(bad, None, 1).is_err());
        }
        assert!(db.search_history("中", None, 101).is_err());
        db.delete_session(2)?;
        drop(db);
        let db = History::open(temp.path())?;
        db.init_desktop()?;
        assert_eq!(db.search_history("中文", None, 10)?.len(), 1);
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM desktop_fts", [], |r| r
                    .get::<_, u32>(0))?,
            2
        );
        Ok(())
    }

    #[test]
    fn indexed_lookup_in_a_multi_session_catalog() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = History::open(temp.path())?;
        db.init_desktop()?;
        for _ in 0..20 {
            db.create_chat()?;
        }
        let batch = db.begin()?;
        for i in 1..=20 {
            for n in 1..=100 {
                let answer = if n == 75 {
                    "此轮命中特定标记"
                } else {
                    "本轮仅包含常规文字"
                };
                batch.add_turn(&format!("chat-{i}"), n, "普通问题", answer)?;
            }
        }
        batch.commit()?;
        let mut samples = Vec::new();
        for _ in 0..25 {
            let start = std::time::Instant::now();
            let hits = db.search_history("特定标记", None, 20)?;
            samples.push(start.elapsed().as_micros());
            assert_eq!(hits.len(), 20);
            assert!(hits.iter().all(|h| h.turn_no == 75));
        }
        eprintln!("FTS5 20 chats x 100 short turns, 20 hits, query microseconds {samples:?}");
        Ok(())
    }

    fn tagged_db() -> Result<(tempfile::TempDir, History)> {
        let temp = tempfile::tempdir()?;
        let mut db = History::open(temp.path())?;
        db.init_desktop()?;
        db.create_chat()?;
        db.create_chat()?;
        let batch = db.begin()?;
        batch.add_turn("chat-1", 1, "标题一", "代码关键词 alpha 中文")?;
        batch.add_turn("chat-2", 1, "标题二", "普通正文")?;
        batch.commit()?;
        Ok((temp, db))
    }

    #[test]
    fn tags_are_normalized_deduplicated_and_persisted() -> Result<()> {
        let (temp, db) = tagged_db()?;
        db.set_session_tags(
            "chat-1",
            &["  项目   A ".into(), "项目 A".into(), "中文".into()],
        )?;
        assert_eq!(
            db.list_all_tags(None)?,
            vec!["中文".to_owned(), "项目 A".to_owned()]
        );
        drop(db);
        let reopened = History::open(temp.path())?;
        reopened.init_desktop()?;
        assert_eq!(
            reopened.list_all_tags(None)?,
            vec!["中文".to_owned(), "项目 A".to_owned()]
        );
        assert_eq!(
            reopened
                .chat_sessions(None)?
                .0
                .iter()
                .find(|session| session.session_id == "chat-1")
                .and_then(|session| session.tags.clone()),
            Some(vec!["中文".into(), "项目 A".into()])
        );
        Ok(())
    }

    #[test]
    fn tag_limits_and_invalid_session_are_rejected_atomically() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        assert!(db.set_session_tags("chat-0", &[]).is_err());
        assert!(db.set_session_tags("chat-1", &["x".repeat(25)]).is_err());
        assert!(
            db.set_session_tags(
                "chat-1",
                &(0..9).map(|i| format!("t{i}")).collect::<Vec<_>>()
            )
            .is_err()
        );
        db.set_session_tags("chat-1", &["keep".into()])?;
        assert!(
            db.set_session_tags("chat-1", &["bad\nvalue".into()])
                .is_err()
        );
        assert_eq!(db.list_all_tags(None)?, vec!["keep".to_owned()]);
        Ok(())
    }

    #[test]
    fn search_sessions_applies_workspace_tag_and_pinned_filters() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = History::open(temp.path())?;
        db.init_desktop()?;
        let ws = db.add_workspace("project", "project-root")?.workspace_id;
        db.create_chat_in(Some(ws))?;
        db.create_chat_in(None)?;
        let batch = db.begin()?;
        batch.add_turn("chat-1", 1, "自由", "代码关键词 alpha")?;
        batch.add_turn("chat-2", 1, "工作区", "代码关键词 beta")?;
        batch.commit()?;
        db.set_session_tags("chat-1", &["自由".into()])?;
        db.set_session_tags("chat-2", &["项目".into()])?;
        db.pin_session(2, true)?;
        assert_eq!(
            db.search_sessions("关键词", None, None, false, 10)?.len(),
            2
        );
        assert_eq!(
            db.search_sessions("关键词", Some(ws), None, false, 10)?[0].session_id,
            "chat-1"
        );
        assert_eq!(
            db.search_sessions("关键词", None, Some("项目"), true, 10)?[0].session_id,
            "chat-2"
        );
        let hit = db
            .search_sessions("alpha", None, Some("自由"), false, 10)?
            .pop()
            .ok_or(HistoryError::Invalid("missing search hit"))?;
        assert_eq!(hit.match_offset, 9);
        assert!(hit.updated_at.0 > 0);
        Ok(())
    }

    #[test]
    fn search_sessions_treats_quotes_and_operators_as_literals() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        for query in ["alpha\" OR 中文", "alpha*", "NOT alpha"] {
            let _ = db.search_sessions(query, None, None, false, 10)?;
        }
        assert!(
            db.search_sessions("alpha", None, None, false, 10)?
                .iter()
                .all(|h| h.snippet.contains("\x02alpha\x03"))
        );
        Ok(())
    }

    #[test]
    fn deleting_a_session_cascades_its_tags() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        db.set_session_tags("chat-1", &["删除后清理".into()])?;
        db.delete_session(1)?;
        assert_eq!(db.list_all_tags(None)?, Vec::<String>::new());
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM session_tags", [], |r| r
                    .get::<_, u32>(0))?,
            0
        );
        assert!(
            db.search_sessions("alpha", None, None, false, 10)?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn archived_sessions_remain_searchable_and_report_state() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        db.archive_session(1, true)?;
        let hit = db
            .search_sessions("alpha", None, None, false, 10)?
            .pop()
            .ok_or(HistoryError::Invalid("missing search hit"))?;
        assert!(hit.archived);
        Ok(())
    }

    #[test]
    fn upgrading_fts_backfills_once_and_tracks_moving_summaries() -> Result<()> {
        let (_temp, mut db) = tagged_db()?;
        let batch = db.begin()?;
        batch.add_turn("chat-1", 2, "second", "answer")?;
        batch.commit()?;
        db.set_session_tags("chat-1", &["保留".into()])?;
        // Simulate the previous title/turn-only catalog with a saved summary.
        db.db.execute_batch(
            "DROP TRIGGER desktop_summary_insert;
             DROP VIEW desktop_search_turns;
             INSERT INTO usage_snapshots(request_id,session_id,task_id,turn_no,snapshot_json)
             VALUES('r','chat-1','t',1,'{}');
             INSERT INTO desktop_summaries VALUES('chat-1',1,'r','首版摘要');",
        )?;
        db.init_desktop()?;
        let changes = db.db.total_changes();
        db.init_desktop()?;
        assert_eq!(db.db.total_changes(), changes);
        let search = |q| db.search_sessions(q, None, Some("保留"), false, 10);
        assert_eq!(search("首版摘要")?[0].turn_no, 1);
        db.db.execute_batch(
            "UPDATE desktop_summaries SET through_no=2,body='第二版';
                             UPDATE turns SET assistant_text='edited' WHERE turn_no=2;",
        )?;
        assert!(search("首版摘要")?.is_empty());
        assert_eq!(search("第二版")?[0].turn_no, 2);
        assert_eq!(search("alpha")?.len(), 1);
        db.db.execute_batch("DELETE FROM desktop_summaries;")?;
        assert!(search("第二版")?.is_empty());
        assert_eq!(search("edited")?.len(), 1);
        db.db
            .execute_batch("INSERT INTO desktop_summaries VALUES('chat-1',1,'r','重新生成');")?;
        assert_eq!(search("重新生成")?.len(), 1);
        db.delete_session(1)?;
        assert!(db.search_history("重新生成", None, 10)?.is_empty());
        Ok(())
    }

    #[test]
    fn match_offsets_follow_unicode_fts_boundaries_and_snippets_are_bounded() -> Result<()> {
        let (_temp, mut db) = tagged_db()?;
        let batch = db.begin()?;
        let text = format!("İ🙂中 café {}", "é".repeat(500));
        batch.add_turn("chat-1", 2, &text, "tail")?;
        batch.commit()?;
        for query in ["cafe", "CAFÉ", "café*"] {
            let hit = db.search_sessions(query, None, None, false, 10)?.remove(0);
            assert_eq!(hit.match_offset, 4);
            assert!(hit.snippet.contains("\x02café\x03"));
            assert!(hit.snippet.chars().count() <= 264);
        }
        let hit = db.search_sessions("ééé", None, None, false, 10)?.remove(0);
        assert!(hit.snippet.ends_with("\x03…"));
        assert!(hit.snippet.chars().count() <= 264);
        Ok(())
    }

    #[test]
    fn literal_search_rejects_empty_tokens_and_excludes_sensitive_fields() -> Result<()> {
        let (_temp, mut db) = tagged_db()?;
        let batch = db.begin()?;
        batch.add_turn("chat-1", 2, "密码：不可展示", "publicneedle")?;
        batch.commit()?;
        db.rename_session(1, "密码：不可展示")?;
        let search = |q| db.search_sessions(q, None, None, false, 10);
        for bad in ["", "   ", "\"", "*", "-", "()", "\0a"] {
            assert!(matches!(search(bad), Err(HistoryError::Invalid(_))));
        }
        for literal in [
            "NEAR(alpha 中文)",
            "alpha\" OR \"普通",
            "' OR 1=1 --",
            "alpha -beta",
        ] {
            assert!(search(literal)?.is_empty());
        }
        assert_eq!(search("(alpha*)")?.len(), 1);
        assert!(search("不可展示")?.is_empty());
        let hit = search("publicneedle")?.remove(0);
        assert!(!hit.title.contains("不可展示"));
        assert!(!hit.snippet.contains("不可展示"));
        assert!(
            !db.search_history("publicneedle", None, 1)?[0]
                .snippet
                .contains("不可展示")
        );
        Ok(())
    }
}
