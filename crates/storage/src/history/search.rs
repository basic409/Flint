//! Desktop-only index. The upper 32 rowid bits identify the chat, the lower
//! 32 bits the turn (zero for its title). Only MATCH candidates join the catalog.
use super::{History, HistoryError, Result, SummaryBatch};
use flint_protocol::{SearchHit, SessionSearchHit, WireU64};
use rusqlite::{
    Connection, OpenFlags, Transaction, TransactionBehavior, functions::FunctionFlags, params,
};
use std::{collections::BTreeMap, thread};

const BREAK: char = '\u{200b}';
const HIDDEN_TITLE: &str = "已隐藏敏感标题";

fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

fn sensitive(text: &str) -> bool {
    SummaryBatch::sensitive_line(text)
        || (text.contains(invisible) && SummaryBatch::sensitive_line(&text.replace(invisible, "")))
}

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
    if sensitive(text) {
        return " ".repeat(text.chars().count());
    }
    tokenize(text)
}

pub(super) fn register(db: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_INNOCUOUS;
    db.create_scalar_function("flint_words", 1, flags, |ctx| {
        Ok(index_field(ctx.get_raw(0).as_str()?))
    })?;
    db.create_scalar_function("flint_title", 2, flags, |ctx| {
        // An automatic title may end before the sensitive marker in its
        // source. Omit it only from search, keeping the catalog unchanged.
        if ctx.get_raw(1).as_str_or_null()?.is_some_and(sensitive) {
            return Ok(String::new());
        }
        Ok(index_field(ctx.get_raw(0).as_str()?))
    })?;
    db.create_scalar_function("flint_tag_key", 1, flags, |ctx| {
        Ok(normalize_tag(ctx.get_raw(0).as_str()?)
            .ok()
            .map(|tag| tag.to_lowercase()))
    })?;
    Ok(())
}

// Use the same projection to validate the stored text and to backfill it.
// FTS5's own integrity check cannot detect a well-formed but stale document.
const DOCUMENTS: &str =
    "SELECT id << 32 AS doc,flint_title(title,prompt) AS body FROM desktop_search_titles
     UNION ALL
     SELECT (s.id << 32) | t.turn_no,
            flint_words(t.user_text) || char(10) || flint_words(t.assistant_text) ||
            CASE WHEN t.summary IS NULL THEN '' ELSE char(10) || flint_words(t.summary) END
     FROM desktop_sessions s JOIN desktop_search_turns t ON t.session_id='chat-'||s.id";

fn virtual_index(tx: &Transaction<'_>) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='desktop_fts'
         AND sql LIKE 'CREATE VIRTUAL TABLE % USING fts5(%')",
        [],
        |r| r.get(0),
    )?)
}

fn has_version(tx: &Transaction<'_>) -> Result<bool> {
    Ok(tx.table_exists(None, "desktop_fts_config")?
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_fts_config WHERE k='version')",
            [],
            |r| r.get::<_, bool>(0),
        )?)
}

fn schema_ready(tx: &Transaction<'_>) -> Result<bool> {
    if !virtual_index(tx)? || !has_version(tx)? {
        return Ok(false);
    }
    let complete: bool = tx.query_row(
        "SELECT count(*)=14 FROM sqlite_schema WHERE
            (type='table' AND name IN ('desktop_fts_data','desktop_fts_idx',
              'desktop_fts_docsize','desktop_fts_content'))
            OR (type='view' AND name IN ('desktop_search_turns','desktop_search_titles'))
            OR (type='trigger' AND name IN ('desktop_index_title','desktop_retitle',
              'desktop_unindex','desktop_index_turn','desktop_answer','desktop_summary_insert',
              'desktop_summary_update','desktop_summary_delete'))",
        [],
        |r| r.get(0),
    )?;
    Ok(complete)
}

fn index_is_current(tx: &Transaction<'_>) -> Result<bool> {
    if !schema_ready(tx)? {
        return Ok(false);
    }
    let integrity: String =
        tx.query_row("PRAGMA integrity_check('desktop_fts')", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Ok(false);
    }
    Ok(tx.query_row(
        &format!(
            "SELECT count(*)=(SELECT count(*) FROM desktop_fts)
                  AND count(*)=count(f.rowid) FROM ({DOCUMENTS}) d
                  LEFT JOIN desktop_fts f ON f.rowid=d.doc AND f.body=d.body"
        ),
        [],
        |r| r.get(0),
    )?)
}

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_tags (
            session_id TEXT NOT NULL,
            tag TEXT NOT NULL CHECK(length(trim(tag)) > 0 AND length(tag) <= 24),
            PRIMARY KEY(session_id, tag)
         ) STRICT;
         CREATE INDEX IF NOT EXISTS session_tags_by_tag ON session_tags(tag, session_id);",
    )?;
    // Only a catalog missing the delete trigger needs an orphan sweep.
    // Ordinary startup must not walk every tag while holding the writer lock.
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
            WHERE type='trigger' AND name='desktop_session_tags_delete')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        tx.execute_batch(
            "CREATE TRIGGER desktop_session_tags_delete AFTER DELETE ON desktop_sessions
             BEGIN DELETE FROM session_tags WHERE session_id='chat-'||OLD.id; END;
             DELETE FROM session_tags WHERE NOT EXISTS (
                SELECT 1 FROM desktop_sessions s WHERE s.id=cast(substr(session_id,6) AS INTEGER)
                AND session_id='chat-'||s.id);",
        )?;
    }
    // A missing trigger or an old view can break ordinary catalog writes.
    // Disconnect those hooks now, leaving any large DROP and backfill to
    // the verifier. Never walk the transcript during catalog bootstrap.
    if !schema_ready(tx)? {
        detach(tx)?;
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM desktop_sessions)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            rebuild(tx)?;
        }
    }
    Ok(())
}

fn detach(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS desktop_index_title;
         DROP TRIGGER IF EXISTS desktop_retitle;
         DROP TRIGGER IF EXISTS desktop_unindex;
         DROP TRIGGER IF EXISTS desktop_index_turn;
         DROP TRIGGER IF EXISTS desktop_answer;
         DROP TRIGGER IF EXISTS desktop_summary_insert;
         DROP TRIGGER IF EXISTS desktop_summary_update;
         DROP TRIGGER IF EXISTS desktop_summary_delete;
         DROP VIEW IF EXISTS desktop_search_turns;
         DROP VIEW IF EXISTS desktop_search_titles;",
    )?;
    Ok(())
}

fn rebuild(tx: &Transaction<'_>) -> Result<()> {
    // FTS5 needs its format version even to drop an index. Bootstrap a
    // missing config from this SQLite build only for the duration of DROP.
    if virtual_index(tx)? && !has_version(tx)? {
        tx.execute_batch(
            "CREATE VIRTUAL TABLE temp.empty_fts USING fts5(body);
             DROP TABLE IF EXISTS desktop_fts_config;
             CREATE TABLE desktop_fts_config AS SELECT * FROM temp.empty_fts_config;
             DROP TABLE temp.empty_fts;",
        )?;
    }
    // Keep the views free of connection-local functions: SQLite reparses
    // them on ALTER TABLE even on connections without flint_words.
    tx.execute_batch(
        "DROP TABLE IF EXISTS desktop_fts;
         CREATE VIRTUAL TABLE desktop_fts USING fts5(body, tokenize='unicode61');
         CREATE VIEW desktop_search_titles AS
            SELECT s.id,s.title,s.updated_at,s.workspace_id,s.pinned,s.archived,
                   CASE WHEN s.custom_title=0 THEN (SELECT user_text FROM turns
                       WHERE session_id='chat-'||s.id AND turn_no=1) END AS prompt
            FROM desktop_sessions s;
         CREATE VIEW desktop_search_turns AS
            SELECT t.session_id,t.turn_no,t.user_text,t.assistant_text,d.body AS summary
            FROM turns t LEFT JOIN desktop_summaries d
              ON d.session_id=t.session_id AND d.through_no=t.turn_no;",
    )?;
    tx.execute(
        &format!("INSERT INTO desktop_fts(rowid,body) {DOCUMENTS}"),
        [],
    )?;
    tx.execute_batch(
        "CREATE TRIGGER desktop_index_title AFTER INSERT ON desktop_sessions BEGIN
            INSERT INTO desktop_fts(rowid,body)
            SELECT id << 32,flint_title(title,prompt) FROM desktop_search_titles WHERE id=NEW.id;
         END;
         CREATE TRIGGER desktop_retitle AFTER UPDATE OF title,custom_title ON desktop_sessions
         WHEN OLD.title<>NEW.title OR OLD.custom_title<>NEW.custom_title BEGIN
            UPDATE desktop_fts SET body=(SELECT flint_title(title,prompt) FROM desktop_search_titles
                WHERE id=NEW.id) WHERE rowid=NEW.id << 32;
         END;
         CREATE TRIGGER desktop_unindex AFTER DELETE ON desktop_sessions BEGIN
            DELETE FROM desktop_fts WHERE rowid BETWEEN OLD.id << 32 AND ((OLD.id << 32) | 4294967295);
         END;
         CREATE TRIGGER desktop_index_turn AFTER INSERT ON turns WHEN NEW.session_id GLOB 'chat-*' BEGIN
            UPDATE desktop_fts SET body=(SELECT flint_title(title,prompt) FROM desktop_search_titles
                WHERE id=cast(substr(NEW.session_id,6) AS INTEGER))
            WHERE NEW.turn_no=1 AND NEW.session_id='chat-'||cast(substr(NEW.session_id,6) AS INTEGER)
              AND rowid=cast(substr(NEW.session_id,6) AS INTEGER) << 32;
            INSERT INTO desktop_fts(rowid,body)
            SELECT (id << 32) | NEW.turn_no,flint_words(NEW.user_text) || char(10) || flint_words(NEW.assistant_text)
            FROM desktop_sessions WHERE id=cast(substr(NEW.session_id,6) AS INTEGER) AND NEW.session_id='chat-'||id;
         END;
         CREATE TRIGGER desktop_answer AFTER UPDATE OF user_text,assistant_text ON turns WHEN NEW.session_id GLOB 'chat-*' BEGIN
            UPDATE desktop_fts SET body=(SELECT flint_title(title,prompt) FROM desktop_search_titles
                WHERE id=cast(substr(NEW.session_id,6) AS INTEGER))
            WHERE NEW.turn_no=1 AND OLD.user_text<>NEW.user_text
              AND NEW.session_id='chat-'||cast(substr(NEW.session_id,6) AS INTEGER)
              AND rowid=cast(substr(NEW.session_id,6) AS INTEGER) << 32;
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

fn repair(db: &Connection) -> Result<()> {
    // Re-read the sources under the writer lock, including edits committed
    // since the read snapshot. Never publish a partially populated index.
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    detach(&tx)?;
    rebuild(&tx)?;
    tx.commit()?;
    Ok(())
}

fn verify(db: &Connection) -> Result<()> {
    // A healthy catalog needs only a WAL read snapshot. Do not hold the
    // writer lock across FTS5 integrity_check or source comparison.
    let tx = db.unchecked_transaction()?;
    let current = index_is_current(&tx)?;
    tx.commit()?;
    if !current {
        repair(db)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) enum Index {
    #[default]
    Unchecked,
    Checking(Check),
    Ready,
}

pub(super) struct Check {
    interrupt: rusqlite::InterruptHandle,
    worker: Option<thread::JoinHandle<Result<()>>>,
}

impl Drop for Check {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.interrupt.interrupt();
            let _ = worker.join();
        }
    }
}

// Check unmarked text before clipping a hit. In particular, highlight markers
// may split a value that only the daemon knows to withhold.
fn visible_title(
    row: &rusqlite::Row<'_>,
    private: &impl Fn(&str) -> bool,
) -> rusqlite::Result<Option<String>> {
    let title: String = row.get(1)?;
    let prompt: Option<&str> = row.get_ref(4)?.as_str_or_null()?;
    let hidden = sensitive(&title)
        || private(&title)
        || prompt.is_some_and(|text| sensitive(text) || private(text));
    if hidden && row.get::<_, u32>(2)? == 0 {
        return Ok(None);
    }
    let body = row.get_ref(5)?.as_str()?.replace(BREAK, "");
    if sensitive(&body) || private(&body) {
        return Ok(None);
    }
    Ok(Some(if hidden { HIDDEN_TITLE.into() } else { title }))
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
    /// Desktop startup prewarms search on its own connection. The completion
    /// signal lets IPC wait outside the serialized history command queue.
    pub fn start_search_check(&self, finished: impl FnOnce() + Send + 'static) -> Result<()> {
        if !self.blobs.writable {
            return Err(HistoryError::Invalid("read-only history"));
        }
        let mut index = self.search_index.borrow_mut();
        if !matches!(*index, Index::Unchecked) {
            return Err(HistoryError::Invalid("search already initialized"));
        }
        let path = self
            .db
            .path()
            .ok_or(HistoryError::Invalid("missing history path"))?;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let interrupt = db.get_interrupt_handle();
        let worker = thread::Builder::new()
            .name("flint-search-check".into())
            .spawn(move || {
                let result = register(&db).and_then(|_| verify(&db));
                drop(db);
                finished();
                result
            })?;
        *index = Index::Checking(Check {
            interrupt,
            worker: Some(worker),
        });
        Ok(())
    }

    pub(super) fn stop_search_check(&self) {
        let mut index = self.search_index.borrow_mut();
        if matches!(*index, Index::Checking(_)) {
            *index = Index::Unchecked;
        }
    }

    fn ensure_search_index(&self) -> Result<()> {
        let mut index = self.search_index.borrow_mut();
        match std::mem::take(&mut *index) {
            Index::Ready => {}
            Index::Checking(mut check) => {
                if let Some(worker) = check.worker.take() {
                    worker
                        .join()
                        .map_err(|_| HistoryError::Invalid("search worker failed"))??;
                }
            }
            Index::Unchecked => verify(&self.db)?,
        }
        *index = Index::Ready;
        Ok(())
    }

    fn search_rows<T>(
        &self,
        sql: &str,
        args: &[&dyn rusqlite::ToSql],
        private: &impl Fn(&str) -> bool,
        hit: impl Fn(&rusqlite::Row<'_>, String) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        self.ensure_search_index()?;
        let run = || -> rusqlite::Result<_> {
            let mut statement = self.db.prepare_cached(sql)?;
            let mut rows = statement.query(args)?;
            let mut hits = Vec::new();
            while let Some(row) = rows.next()? {
                if let Some(title) = visible_title(row, private)? {
                    hits.push(hit(row, title)?);
                }
            }
            Ok(hits)
        };
        // A long-lived desktop connection can outlive a damaged index.
        // Retry once, only on an FTS-specific failure. Propagate other
        // database errors without trying to replace the catalog.
        match run() {
            Err(error)
                if error.sqlite_error().is_some_and(|e| {
                    e.extended_code.get() == rusqlite::ffi::SQLITE_CORRUPT_VTAB
                }) || error.to_string().starts_with("no such table: desktop_fts") =>
            {
                repair(&self.db)?;
                Ok(run()?)
            }
            result => Ok(result?),
        }
    }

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
        self.search_history_guarded(query, workspace_id, limit, |_| false)
    }

    pub fn search_history_guarded(
        &self,
        query: &str,
        workspace_id: Option<u32>,
        limit: u32,
        private: impl Fn(&str) -> bool,
    ) -> Result<Vec<SearchHit>> {
        let phrase = Self::search_phrase(query, limit)?;
        self.search_rows(
            "SELECT s.id,s.title,desktop_fts.rowid & 4294967295,
                snippet(desktop_fts,0,char(2),char(3),'…',28),
                s.prompt,desktop_fts.body
             FROM desktop_fts JOIN desktop_search_titles s ON s.id=((desktop_fts.rowid >> 32) & 4294967295)
             WHERE desktop_fts MATCH ?1 AND (?2 IS NULL OR s.workspace_id=?2)
             ORDER BY rank LIMIT ?3",
            params![phrase, workspace_id, limit],
            &private,
            |row, title| Ok(SearchHit {
                session_id: format!("chat-{}", row.get::<_, u32>(0)?),
                title,
                turn_no: row.get(2)?,
                snippet: excerpt(row.get_ref(3)?.as_str()?),
            }),
        )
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
        self.search_sessions_guarded(query, workspace_id, tag, pinned_only, limit, |_| false)
    }

    pub fn search_sessions_guarded(
        &self,
        query: &str,
        workspace_id: Option<u32>,
        tag: Option<&str>,
        pinned_only: bool,
        limit: u32,
        private: impl Fn(&str) -> bool,
    ) -> Result<Vec<SessionSearchHit>> {
        let phrase = Self::search_phrase(query, limit)?;
        let tag = tag.map(normalize_tag).transpose()?;
        if tag.as_deref().is_some_and(&private) {
            return Err(HistoryError::Invalid("invalid session tag"));
        }
        let tag = tag.map(|t| t.to_lowercase());
        self.search_rows(
            "SELECT s.id,s.title,desktop_fts.rowid & 4294967295,
                    highlight(desktop_fts,0,char(2),char(3)),
                    s.prompt,desktop_fts.body,
                    s.updated_at,s.workspace_id,s.pinned,s.archived,
                    coalesce((SELECT group_concat(tag,char(31)) FROM session_tags
                              WHERE session_id='chat-'||s.id),'')
             FROM desktop_fts
             JOIN desktop_search_titles s ON s.id=((desktop_fts.rowid >> 32) & 4294967295)
             WHERE desktop_fts MATCH ?1
               AND (?2 IS NULL OR s.workspace_id=?2)
               AND (?3 IS NULL OR EXISTS(
                    SELECT 1 FROM session_tags filter_tag
                    WHERE filter_tag.session_id='chat-'||s.id AND flint_tag_key(filter_tag.tag)=?3))
               AND (?4=0 OR s.pinned=1)
             ORDER BY s.updated_at DESC,s.id DESC,desktop_fts.rowid DESC
             LIMIT ?5",
            params![phrase, workspace_id, tag, pinned_only, limit],
            &private,
            |row, title| {
                let marked = row.get_ref(3)?.as_str()?;
                let offset = marked
                    .chars()
                    .take_while(|&c| c != '\x02')
                    .filter(|&c| c != BREAK)
                    .count() as u32;
                let updated: i64 = row.get(6)?;
                let updated_at = u64::try_from(updated)
                    .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, updated))?;
                let mut tags = decode_tags(row.get_ref(10)?.as_str()?);
                tags.retain(|tag| !private(tag));
                Ok(SessionSearchHit {
                    session_id: format!("chat-{}", row.get::<_, u32>(0)?),
                    title,
                    turn_no: row.get(2)?,
                    snippet: excerpt(marked),
                    match_offset: offset,
                    updated_at: WireU64(updated_at),
                    workspace_id: row.get(7)?,
                    pinned: row.get(8)?,
                    archived: row.get(9)?,
                    tags,
                })
            },
        )
    }

    pub fn set_session_tags(&self, session_id: &str, tags: &[String]) -> Result<()> {
        self.set_session_tags_guarded(session_id, tags, |_| false)
    }

    pub fn set_session_tags_guarded(
        &self,
        session_id: &str,
        tags: &[String],
        private: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let Some(id) = session_id
            .strip_prefix("chat-")
            .and_then(|value| value.parse::<u32>().ok())
        else {
            return Err(HistoryError::Invalid("invalid session ID"));
        };
        if session_id != format!("chat-{id}") {
            return Err(HistoryError::Invalid("invalid session tags"));
        }
        let mut normalized = BTreeMap::new();
        for value in tags {
            let tag = normalize_tag(value)?;
            if private(&tag) {
                return Err(HistoryError::Invalid("invalid session tag"));
            }
            normalized.entry(tag.to_lowercase()).or_insert(tag);
            if normalized.len() > 8 {
                return Err(HistoryError::Invalid("invalid session tags"));
            }
        }
        // Serialize the existence check and replacement with deletion and
        // other writers. A deferred read snapshot cannot always be upgraded.
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_sessions WHERE id=?1)",
            [id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(HistoryError::Invalid("unknown desktop record"));
        }
        tx.execute("DELETE FROM session_tags WHERE session_id=?1", [session_id])?;
        for tag in normalized.into_values() {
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
            "SELECT min(st.tag) FROM session_tags st
             JOIN desktop_sessions s ON s.id=cast(substr(st.session_id,6) AS INTEGER)
             WHERE st.session_id='chat-'||s.id AND (?1 IS NULL OR s.workspace_id=?1)
               AND flint_tag_key(st.tag) IS NOT NULL
             GROUP BY flint_tag_key(st.tag) ORDER BY flint_tag_key(st.tag)",
        )?;
        let rows = statement.query_map([workspace_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn normalize_tag(value: &str) -> Result<String> {
    if value.contains(invisible) {
        return Err(HistoryError::Invalid("invalid session tag"));
    }
    let mut normalized = String::new();
    for word in value.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        if normalized.len() + word.len() > 24 * 4 {
            return Err(HistoryError::Invalid("invalid session tag"));
        }
        normalized.push_str(word);
    }
    if normalized.is_empty() || normalized.chars().count() > 24 || sensitive(&normalized) {
        return Err(HistoryError::Invalid("invalid session tag"));
    }
    Ok(normalized)
}

pub(super) fn decode_tags(value: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    value
        .split('\x1f')
        .filter_map(|tag| normalize_tag(tag).ok())
        .filter(|tag| seen.insert(tag.to_lowercase()))
        .collect()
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
    fn catalog_startup_never_projects_turns_and_background_check_repairs_stale_content()
    -> Result<()> {
        let (temp, db) = tagged_db()?;
        db.db
            .execute_batch("UPDATE desktop_fts SET body='stale' WHERE rowid=(1 << 32) | 1")?;
        drop(db);
        let db = History::open(temp.path())?;
        // A deterministic check of the startup path, independent of disk speed.
        db.db.remove_function("flint_words", 1)?;
        db.init_desktop()?;
        assert_eq!(db.chat_sessions_in(None, false)?.0.len(), 2);
        let (signal, ready) = std::sync::mpsc::channel();
        db.start_search_check(move || {
            let _ = signal.send(thread::current().id());
        })?;
        let worker = ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("verification finished");
        assert_ne!(worker, thread::current().id());
        assert!(
            db.search_sessions("stale", None, None, false, 5)?
                .is_empty()
        );
        assert_eq!(db.search_history("alpha", None, 1)?.len(), 1);
        let reader = History::read_only(temp.path())?;
        assert!(reader.start_search_check(|| {}).is_err());
        assert_eq!(reader.search_history("alpha", None, 1)?.len(), 1);
        Ok(())
    }

    #[test]
    fn missing_index_defers_backfill_and_keeps_intervening_writes() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        db.db.execute_batch("DROP TABLE desktop_fts")?;
        db.init_desktop()?;
        assert!(!db.db.table_exists(None, "desktop_fts")?);
        db.rename_session(1, "renamed")?;
        db.start_search_check(|| {})?;
        assert_eq!(db.search_history("renamed", None, 1)?.len(), 1);
        assert_eq!(db.search_history("alpha", None, 1)?.len(), 1);
        db.rename_session(1, "afterwards")?;
        assert_eq!(db.search_history("afterwards", None, 1)?.len(), 1);
        Ok(())
    }

    #[test]
    fn live_search_can_repair_a_lost_or_corrupt_virtual_table() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        db.set_session_tags("chat-1", &["project".into()])?;
        assert_eq!(db.search_history("alpha", None, 1)?.len(), 1);
        db.db.execute_batch("DROP TABLE desktop_fts")?;
        assert_eq!(db.search_history("alpha", None, 1)?.len(), 1);
        db.db
            .execute_batch("DELETE FROM desktop_fts_data WHERE id>10")?;
        assert_eq!(
            db.search_sessions("alpha", None, Some("project"), false, 1)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn damaged_indexes_recover_from_sources_once_without_losing_metadata() -> Result<()> {
        for damage in [
            "DROP TABLE desktop_fts",
            "DROP TRIGGER desktop_answer",
            "DROP TRIGGER desktop_unindex",
            "DELETE FROM desktop_fts WHERE rowid=(1 << 32) | 1",
            "UPDATE desktop_fts SET body='stale' WHERE rowid=(1 << 32) | 1",
            "INSERT INTO desktop_fts(rowid,body) VALUES((1 << 32) | 20,'stale')",
            "DELETE FROM desktop_fts_data WHERE id>10",
            "DROP TABLE desktop_fts_docsize",
            "DROP TABLE desktop_fts_config",
            "DELETE FROM desktop_fts_config",
            "DROP TABLE desktop_fts; CREATE TABLE desktop_fts(body TEXT)",
        ] {
            let (temp, db) = tagged_db()?;
            db.set_session_tags("chat-1", &["keep".into()])?;
            db.pin_session(1, true)?;
            db.archive_session(1, true)?;
            db.db.execute_batch(
                "INSERT INTO usage_snapshots(request_id,session_id,task_id,turn_no,snapshot_json)
                 VALUES('r','chat-1','t',1,'{}');
                 INSERT INTO desktop_summaries VALUES('chat-1',1,'r','摘要内容');",
            )?;
            db.db.execute_batch(damage)?;
            drop(db);
            let db = History::open(temp.path())?;
            db.init_desktop()?;
            let changes = db.db.total_changes();
            db.init_desktop()?;
            assert_eq!(db.db.total_changes(), changes, "{damage}");
            for query in ["alpha", "摘要内容"] {
                let hits = db.search_sessions(query, None, Some("keep"), true, 5)?;
                assert_eq!(hits.len(), 1, "{damage}");
                assert!(hits[0].archived);
            }
            assert!(db.search_history("stale", None, 5)?.is_empty(), "{damage}");
            db.db.execute_batch(
                "UPDATE turns SET assistant_text='edited' WHERE session_id='chat-1'",
            )?;
            assert_eq!(db.search_history("edited", None, 5)?.len(), 1, "{damage}");
            db.delete_session(1)?;
            let n: u32 = db
                .db
                .query_row("SELECT count(*) FROM desktop_fts", [], |r| r.get(0))?;
            assert_eq!(n, 2, "{damage}");
        }
        Ok(())
    }

    #[test]
    fn queries_are_literal_or_rejected_before_match_in_both_apis() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        for query in [
            "\"alpha\"*",
            "NEAR(alpha 中文, 1)",
            "alpha AND beta",
            "alpha OR 普通",
            "alpha NOT beta",
            "body:alpha",
            "a:*()[]{}",
            "🙂alpha中文",
            "中文…\"\"\"",
            "((中))",
            "a\x02\x03",
            &"a ".repeat(128),
            &"中".repeat(85),
            &format!("{}a", "\"".repeat(255)),
        ] {
            let hits = db.search_sessions(query, None, None, false, 5)?;
            assert_eq!(hits.len(), db.search_history(query, None, 5)?.len());
            assert!(hits.iter().all(|hit| hit.session_id == "chat-1"));
        }
        assert_eq!(db.search_history("alpha中文", None, 1)?.len(), 1);
        for query in [
            "",
            "  ",
            "\0",
            "⭐🙂",
            "\"\"*:*",
            "✨ ( )",
            "a\0b",
            &"a".repeat(257),
            &"中".repeat(86),
        ] {
            assert!(matches!(
                db.search_sessions(query, None, None, false, 5),
                Err(HistoryError::Invalid(_))
            ));
            assert!(matches!(
                db.search_history(query, None, 5),
                Err(HistoryError::Invalid(_))
            ));
        }
        for limit in [0, 101, u32::MAX] {
            assert!(matches!(
                db.search_sessions("alpha", None, None, false, limit),
                Err(HistoryError::Invalid(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn auto_titles_and_summaries_are_checked_before_shortening_or_highlighting() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = History::open(temp.path())?;
        db.init_desktop()?;
        db.create_chat()?;
        let batch = db.begin()?;
        batch.add_turn(
            "chat-1",
            1,
            &format!("hiddenword\n{}密码", "长".repeat(600)),
            "visibleword",
        )?;
        batch.commit()?;
        db.db.execute_batch(
            "INSERT INTO usage_snapshots(request_id,session_id,task_id,turn_no,snapshot_json)
             VALUES('r','chat-1','t',1,'{}');
             INSERT INTO desktop_summaries VALUES('chat-1',1,'r','summaryhidden 密'||char(8203)||'码');",
        )?;
        for legacy in [false, true] {
            if legacy {
                // An old catalog may contain a searchable automatic title.
                db.db.execute_batch(
                    "UPDATE desktop_fts SET body='hiddenword' WHERE rowid=1 << 32;
                     DROP VIEW desktop_search_titles;",
                )?;
                db.init_desktop()?;
            }
            assert_eq!(db.chat_title(1)?, "hiddenword");
            // A raw MATCH bypasses the public query's verification barrier.
            db.ensure_search_index()?;
            assert_eq!(db.db.query_row(
                "SELECT count(*) FROM desktop_fts WHERE desktop_fts MATCH 'hiddenword OR summaryhidden'",
                [], |row| row.get::<_, u32>(0),
            )?, 0);
            for query in ["hiddenword", "summaryhidden"] {
                assert!(db.search_history(query, None, 5)?.is_empty());
                assert!(db.search_sessions(query, None, None, false, 5)?.is_empty());
            }
            let hit = db
                .search_sessions("visibleword", None, None, false, 5)?
                .remove(0);
            assert!(!hit.title.contains("hiddenword"));
            assert!(!hit.snippet.contains("summaryhidden"));
            assert!(
                !db.search_history("visibleword", None, 1)?[0]
                    .snippet
                    .contains("summaryhidden")
            );
        }
        db.rename_session(1, "publictitle")?;
        db.init_desktop()?;
        assert_eq!(db.search_history("publictitle", None, 5)?.len(), 1);
        Ok(())
    }

    #[test]
    fn additional_redaction_sees_whole_plain_fields_before_highlights_and_clipping() -> Result<()> {
        let (_temp, mut db) = tagged_db()?;
        let batch = db.begin()?;
        batch.add_turn(
            "chat-1",
            2,
            "visible",
            &format!("{} 私有文本", "normal ".repeat(100)),
        )?;
        batch.commit()?;
        let private = |text: &str| text.contains("私有文本");
        assert!(
            db.set_session_tags_guarded("chat-1", &["私有    文本".into()], |tag| tag
                == "私有 文本")
                .is_err()
        );
        for query in ["visible", "有文", "私有文本"] {
            assert!(
                db.search_history_guarded(query, None, 5, private)?
                    .is_empty()
            );
            assert!(
                db.search_sessions_guarded(query, None, None, false, 5, private)?
                    .is_empty()
            );
        }
        db.set_session_tags("chat-1", &["私有文本".into(), "safe".into()])?;
        db.rename_session(1, "私有文本")?;
        let hits = db.search_sessions_guarded("alpha", None, None, false, 5, private)?;
        assert_eq!(hits[0].title, HIDDEN_TITLE);
        assert_eq!(hits[0].tags, ["safe"]);
        assert!(
            db.search_history_guarded("私有", None, 5, private)?
                .is_empty()
        );
        Ok(())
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
    fn tag_identity_uses_normalized_whitespace_and_case_across_archives() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        let long = "🙂".repeat(24);
        let mut tags = vec!["  Café\u{3000} A  ".into(), "CAFÉ a".into(), long.clone()];
        tags.extend((1..=6).map(|i| format!("t{i}")));
        db.set_session_tags("chat-1", &tags)?;
        db.set_session_tags("chat-2", &["café a".into()])?;
        db.archive_session(1, true)?;
        db.pin_session(1, true)?;
        let labels = db.list_all_tags(None)?;
        assert_eq!(labels.len(), 8);
        assert!(labels.contains(&long));
        assert!(labels.contains(&"Café A".into()));
        let hits = db.search_sessions("alpha", None, Some("CAFÉ   a"), true, 5)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].tags.len(), 8);
        assert!(hits[0].archived && hits[0].pinned);
        for invalid in [
            "  ",
            "bad\u{001f}tag",
            "tag\t",
            "\u{200b}",
            "\u{202e}a",
            "密码",
            &"🙂".repeat(25),
        ] {
            assert!(matches!(
                db.set_session_tags("chat-1", &[invalid.into()]),
                Err(HistoryError::Invalid(_))
            ));
            assert!(matches!(
                db.search_sessions("alpha", None, Some(invalid), false, 1),
                Err(HistoryError::Invalid(_))
            ));
        }
        tags.push("ninth".into());
        assert!(db.set_session_tags("chat-1", &tags).is_err());
        assert_eq!(db.list_all_tags(None)?, labels);
        db.pin_session(1, false)?;
        assert!(
            db.search_sessions("alpha", None, Some("café a"), true, 5)?
                .is_empty()
        );
        db.archive_session(1, false)?;
        db.set_session_tags("chat-1", &[])?;
        assert_eq!(db.list_all_tags(None)?, ["café a"]);
        Ok(())
    }

    #[test]
    fn concurrent_replacements_are_atomic_and_delete_cannot_leave_orphans() -> Result<()> {
        let (temp, db) = tagged_db()?;
        let other = History::open(temp.path())?;
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| -> Result<()> {
            let gate = &start;
            let writer = scope.spawn(move || -> Result<()> {
                gate.wait();
                for _ in 0..16 {
                    other.set_session_tags("chat-1", &["red".into(), "rose".into()])?;
                }
                Ok(())
            });
            start.wait();
            for _ in 0..16 {
                db.set_session_tags("chat-1", &["blue".into(), "sky".into()])?;
                let tags = db.list_all_tags(None)?;
                assert!(tags == ["blue", "sky"] || tags == ["red", "rose"]);
            }
            writer.join().expect("tag writer")?;
            Ok(())
        })?;
        let other = History::open(temp.path())?;
        std::thread::scope(|scope| -> Result<()> {
            let gate = &start;
            let writer = scope.spawn(move || {
                gate.wait();
                other.set_session_tags("chat-1", &["last".into()])
            });
            start.wait();
            db.delete_session(1)?;
            assert!(matches!(
                writer.join().expect("tag writer"),
                Ok(()) | Err(HistoryError::Invalid(_))
            ));
            Ok(())
        })?;
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM session_tags", [], |r| r
                    .get::<_, u32>(0))?,
            0
        );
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
    fn restoring_the_tag_trigger_cleans_up_missed_deletions() -> Result<()> {
        let (_temp, db) = tagged_db()?;
        db.set_session_tags("chat-1", &["keep".into()])?;
        db.db.execute_batch(
            "DROP TRIGGER desktop_session_tags_delete;
             INSERT INTO session_tags VALUES('chat-3','orphan');",
        )?;
        db.init_desktop()?;
        assert_eq!(db.list_all_tags(None)?, ["keep"]);
        db.delete_session(1)?;
        let count: u32 = db
            .db
            .query_row("SELECT count(*) FROM session_tags", [], |r| r.get(0))?;
        assert_eq!(count, 0);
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
