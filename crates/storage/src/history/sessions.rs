//! Desktop catalog lifecycle. All destructive changes are restricted to the
//! private database and its own unreferenced, content-addressed blobs.
use super::{History, HistoryError, Result};
use crate::{GoalCriterion, GoalStatus, SessionGoalRecord};
use rusqlite::{Transaction, TransactionBehavior, params, types::ValueRef};
use serde_json::{Value, json};
use std::collections::HashSet;

// Even four-byte characters at every field limit fit in 32 KiB with JSON framing.
const MAX_GOAL_BYTES: usize = 32 * 1024;
const INVALID_GOAL_JSON: HistoryError = HistoryError::Invalid("invalid session goal JSON");

fn valid_goal_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= limit
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r'))
}

impl SessionGoalRecord {
    fn validate(&self) -> Result<()> {
        if !valid_goal_text(&self.objective, 512) {
            return Err(HistoryError::Invalid("invalid goal objective"));
        }
        if self.criteria.len() > 20 {
            return Err(HistoryError::Invalid("too many goal criteria"));
        }
        let mut ids = HashSet::new();
        for item in &self.criteria {
            if item.id.is_empty()
                || item.id.chars().count() > 64
                || item.id.chars().any(|c| c.is_whitespace() || c.is_control())
                || !ids.insert(&item.id)
            {
                return Err(HistoryError::Invalid(
                    "invalid or duplicate goal criterion id",
                ));
            }
            if !valid_goal_text(&item.text, 256) {
                return Err(HistoryError::Invalid("invalid goal criterion text"));
            }
        }
        Ok(())
    }
}

// The storage crate depends on serde_json directly. Keep the same object shape for
// callers and SQLite, including the explicit status and order of the checklist.
impl From<&GoalStatus> for Value {
    fn from(status: &GoalStatus) -> Self {
        match status {
            GoalStatus::Active => "active".into(),
            GoalStatus::Completed => "completed".into(),
        }
    }
}

impl TryFrom<&Value> for GoalStatus {
    type Error = HistoryError;

    fn try_from(value: &Value) -> Result<Self> {
        match value.as_str() {
            Some("active") => Ok(Self::Active),
            Some("completed") => Ok(Self::Completed),
            _ => Err(INVALID_GOAL_JSON),
        }
    }
}

impl From<&GoalCriterion> for Value {
    fn from(item: &GoalCriterion) -> Self {
        json!({"id": item.id, "text": item.text, "done": item.done})
    }
}

impl TryFrom<&Value> for GoalCriterion {
    type Error = HistoryError;

    fn try_from(value: &Value) -> Result<Self> {
        if value.as_object().is_none_or(|fields| fields.len() != 3) {
            return Err(INVALID_GOAL_JSON);
        }
        Ok(Self {
            id: value["id"].as_str().ok_or(INVALID_GOAL_JSON)?.into(),
            text: value["text"].as_str().ok_or(INVALID_GOAL_JSON)?.into(),
            done: value["done"].as_bool().ok_or(INVALID_GOAL_JSON)?,
        })
    }
}

impl From<&SessionGoalRecord> for Value {
    fn from(goal: &SessionGoalRecord) -> Self {
        let mut value = json!({"objective": goal.objective, "status": Value::from(&goal.status)});
        value["criteria"] = goal.criteria.iter().map(Value::from).collect();
        value
    }
}

impl TryFrom<&Value> for SessionGoalRecord {
    type Error = HistoryError;

    fn try_from(value: &Value) -> Result<Self> {
        if value.as_object().is_none_or(|fields| fields.len() != 3) {
            return Err(INVALID_GOAL_JSON);
        }
        let items = value["criteria"].as_array().ok_or(INVALID_GOAL_JSON)?;
        if items.len() > 20 {
            return Err(HistoryError::Invalid("too many goal criteria"));
        }
        let goal = Self {
            objective: value["objective"].as_str().ok_or(INVALID_GOAL_JSON)?.into(),
            criteria: items
                .iter()
                .map(GoalCriterion::try_from)
                .collect::<Result<_>>()?,
            status: GoalStatus::try_from(&value["status"])?,
        };
        goal.validate()?;
        Ok(goal)
    }
}

fn title(prompt: &str) -> String {
    let sentence = prompt
        .trim_start_matches(|c: char| c.is_whitespace() || "#>*-\u{feff}".contains(c))
        .split(['\n', '\r', '。', '！', '？', '!', '?'])
        .next()
        .unwrap_or_default();
    let mut out = String::new();
    let mut space = false;
    for c in sentence.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
        } else {
            if out.len() + usize::from(space) + c.len_utf8() > 128 {
                break;
            }
            if space {
                out.push(' ');
            }
            out.push(c);
            space = false;
        }
    }
    if out.is_empty() {
        "新对话".into()
    } else {
        out
    }
}

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    // Provenance survives deletion of the parent. Catalog IDs are never reused.
    if !tx.column_exists(None, "desktop_sessions", "parent_session_id")? {
        tx.execute_batch("ALTER TABLE desktop_sessions ADD COLUMN parent_session_id TEXT")?;
    }
    if !tx.column_exists(None, "desktop_sessions", "forked_from_turn")? {
        tx.execute_batch("ALTER TABLE desktop_sessions ADD COLUMN forked_from_turn INTEGER")?;
    }
    if !tx.column_exists(None, "desktop_workspaces", "alias")? {
        tx.execute_batch("ALTER TABLE desktop_workspaces ADD COLUMN alias TEXT")?;
    }
    if !tx.column_exists(None, "desktop_sessions", "goal_json")? {
        tx.execute_batch("ALTER TABLE desktop_sessions ADD COLUMN goal_json TEXT")?;
    }
    if !tx.column_exists(None, "desktop_sessions", "title")? {
        tx.execute_batch(
            "ALTER TABLE desktop_sessions ADD COLUMN title TEXT NOT NULL DEFAULT '新对话';
             ALTER TABLE desktop_sessions ADD COLUMN custom_title INTEGER NOT NULL DEFAULT 0 CHECK(custom_title IN (0,1));
             ALTER TABLE desktop_sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1));
             ALTER TABLE desktop_sessions ADD COLUMN archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1));
             ALTER TABLE desktop_sessions ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
             UPDATE desktop_sessions SET updated_at=id;")?;
        let mut first = tx.prepare(
            "SELECT s.id,substr(t.user_text,1,512) FROM desktop_sessions s
             JOIN turns t ON t.session_id='chat-'||s.id AND t.turn_no=1",
        )?;
        let mut rows = first.query([])?;
        let mut update = tx.prepare("UPDATE desktop_sessions SET title=?2 WHERE id=?1")?;
        while let Some(row) = rows.next()? {
            let prompt: String = row.get(1)?;
            update.execute(params![row.get::<_, u32>(0)?, title(&prompt)])?;
        }
    }
    // Keep IDs monotonic even after deleting the newest entry. A delayed
    // command must never target a new chat or workspace under a retired ID.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS desktop_sequence (
             singleton INTEGER PRIMARY KEY CHECK(singleton=1),chat INTEGER NOT NULL,
             workspace INTEGER NOT NULL,tick INTEGER NOT NULL) STRICT;
         INSERT INTO desktop_sequence SELECT 1,
             (SELECT coalesce(max(id),0) FROM desktop_sessions),
             (SELECT coalesce(max(id),0) FROM desktop_workspaces),
             (SELECT coalesce(max(updated_at),0) FROM desktop_sessions)
             WHERE NOT EXISTS(SELECT 1 FROM desktop_sequence WHERE singleton=1);
         CREATE TRIGGER IF NOT EXISTS desktop_project_insert AFTER INSERT ON desktop_workspaces BEGIN
             UPDATE desktop_sequence SET workspace=max(workspace,NEW.id);
         END;
         CREATE TRIGGER IF NOT EXISTS desktop_chat_insert AFTER INSERT ON desktop_sessions BEGIN
             UPDATE desktop_sequence SET chat=max(chat,NEW.id),tick=tick+1;
             UPDATE desktop_sessions SET updated_at=(SELECT tick FROM desktop_sequence) WHERE id=NEW.id;
         END;
         CREATE TRIGGER IF NOT EXISTS desktop_chat_update AFTER UPDATE OF title,pinned,archived ON desktop_sessions BEGIN
             UPDATE desktop_sequence SET tick=tick+1;
             UPDATE desktop_sessions SET updated_at=(SELECT tick FROM desktop_sequence) WHERE id=NEW.id;
         END;
         CREATE TRIGGER IF NOT EXISTS desktop_goal_update AFTER UPDATE OF goal_json ON desktop_sessions
             WHEN OLD.goal_json IS NOT NEW.goal_json BEGIN
             UPDATE desktop_sequence SET tick=tick+1;
             UPDATE desktop_sessions SET updated_at=(SELECT tick FROM desktop_sequence) WHERE id=NEW.id;
         END;
         CREATE INDEX IF NOT EXISTS desktop_catalog ON desktop_sessions(archived,pinned DESC,updated_at DESC,id DESC);
         CREATE TABLE IF NOT EXISTS desktop_blob_gc (hash TEXT PRIMARY KEY) STRICT;
         CREATE TRIGGER IF NOT EXISTS desktop_orphan AFTER DELETE ON blob_refs
             WHEN NOT EXISTS(SELECT 1 FROM blob_refs WHERE blob_hash=OLD.blob_hash) BEGIN
             INSERT OR IGNORE INTO desktop_blob_gc VALUES(OLD.blob_hash);
         END;")?;
    Ok(())
}

pub(super) fn touch_turn(
    tx: &Transaction<'_>,
    session: &str,
    number: u32,
    prompt: &str,
) -> Result<()> {
    let Some(id) = session
        .strip_prefix("chat-")
        .and_then(|s| s.parse::<u32>().ok())
    else {
        return Ok(());
    };
    if session == format!("chat-{id}") {
        tx.execute("UPDATE desktop_sessions SET title=CASE WHEN custom_title=0 AND ?2=1 THEN ?3 ELSE title END WHERE id=?1",
            params![id,number,(number==1).then(||title(prompt))])?;
    }
    Ok(())
}

fn changed(count: usize) -> Result<()> {
    if count != 1 {
        return Err(HistoryError::Invalid("unknown desktop record"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;

impl History {
    /// A missing goal is distinct from a missing chat, including on legacy read-only catalogs.
    pub fn session_goal(&self, chat_id: u32) -> Result<Option<SessionGoalRecord>> {
        let sql = if self
            .db
            .column_exists(None, "desktop_sessions", "goal_json")?
        {
            "SELECT goal_json FROM desktop_sessions WHERE id=?1"
        } else {
            "SELECT NULL FROM desktop_sessions WHERE id=?1"
        };
        let mut stmt = self.db.prepare_cached(sql)?;
        let mut rows = stmt.query([chat_id])?;
        let row = rows
            .next()?
            .ok_or(HistoryError::Invalid("unknown desktop record"))?;
        match row.get_ref(0)? {
            ValueRef::Null => Ok(None),
            ValueRef::Text(raw) if raw.len() <= MAX_GOAL_BYTES => {
                let value: Value = serde_json::from_slice(raw).map_err(|_| INVALID_GOAL_JSON)?;
                SessionGoalRecord::try_from(&value).map(Some)
            }
            _ => Err(INVALID_GOAL_JSON),
        }
    }

    /// Replace the complete goal or clear it with None, even if the previous JSON is damaged.
    pub fn set_session_goal(&self, chat_id: u32, goal: Option<&SessionGoalRecord>) -> Result<()> {
        let json = match goal {
            Some(goal) => {
                goal.validate()?;
                Some(Value::from(goal).to_string())
            }
            None => None,
        };
        changed(self.db.execute(
            "UPDATE desktop_sessions SET goal_json=?2 WHERE id=?1",
            params![chat_id, json],
        )?)
    }

    /// Return None for a chat without a goal. An unknown criterion is an error.
    pub fn toggle_goal_criterion(
        &self,
        chat_id: u32,
        criterion_id: &str,
        done: bool,
    ) -> Result<Option<SessionGoalRecord>> {
        // Take the writer lock before reading so separate workers cannot lose each other's checks.
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let mut goal = self.session_goal(chat_id)?;
        if let Some(goal) = &mut goal {
            let item = goal
                .criteria
                .iter_mut()
                .find(|item| item.id == criterion_id)
                .ok_or(HistoryError::Invalid("unknown goal criterion"))?;
            if item.done != done {
                item.done = done;
                self.set_session_goal(chat_id, Some(goal))?;
            }
        }
        tx.commit()?;
        Ok(goal)
    }

    /// Keep every criterion in input order, with one line per item even for multiline text.
    pub fn format_goal_anchor(goal: &SessionGoalRecord) -> String {
        fn line(text: &str) -> String {
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        let status = match goal.status {
            GoalStatus::Active => "进行中",
            GoalStatus::Completed => "已完成",
        };
        let mut anchor = format!("会话目标（{status}） {}", line(&goal.objective));
        for item in &goal.criteria {
            anchor.push_str(if item.done { "\n- [x] " } else { "\n- [ ] " });
            anchor.push_str(&item.id);
            anchor.push(' ');
            anchor.push_str(&line(&item.text));
        }
        anchor
    }

    pub fn rename_workspace(&self, id: u32, alias: Option<&str>) -> Result<()> {
        if alias.is_some_and(|value| {
            value.chars().any(char::is_control) || value.trim().chars().count() > 64
        }) {
            return Err(HistoryError::Invalid("invalid workspace alias"));
        }
        let alias = alias.map(str::trim).filter(|value| !value.is_empty());
        changed(self.db.execute(
            "UPDATE desktop_workspaces SET alias=?2 WHERE id=?1",
            params![id, alias],
        )?)
    }

    pub(super) fn validate_title(label: &str) -> Result<&str> {
        if label.trim().is_empty() || label.len() > 128 || label.chars().any(char::is_control) {
            return Err(HistoryError::Invalid("invalid session title"));
        }
        Ok(label.trim())
    }

    pub fn rename_session(&self, id: u32, label: &str) -> Result<()> {
        changed(self.db.execute(
            "UPDATE desktop_sessions SET title=?2,custom_title=1 WHERE id=?1",
            params![id, Self::validate_title(label)?],
        )?)
    }

    pub fn pin_session(&self, id: u32, pinned: bool) -> Result<()> {
        changed(self.db.execute(
            "UPDATE desktop_sessions SET pinned=?2 WHERE id=?1",
            params![id, pinned],
        )?)
    }

    pub fn archive_session(&self, id: u32, archived: bool) -> Result<()> {
        changed(self.db.execute(
            "UPDATE desktop_sessions SET archived=?2 WHERE id=?1",
            params![id, archived],
        )?)
    }

    pub fn chat_title(&self, id: u32) -> Result<String> {
        Ok(self.db.query_row(
            "SELECT title FROM desktop_sessions WHERE id=?1",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn last_turn(&self, session: &str) -> Result<u32> {
        Ok(self.db.query_row(
            "SELECT coalesce(max(turn_no),0) FROM turns WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )?)
    }

    pub fn next_export_turn(&self, session: &str, after: u32, through: u32) -> Result<super::Turn> {
        let number: u32 = self.db.query_row(
            "SELECT min(turn_no) FROM turns WHERE session_id=?1 AND turn_no>?2 AND turn_no<=?3",
            params![session, after, through],
            |r| r.get(0),
        )?;
        self.bounded_page(session, number.checked_add(1), 1)?
            .pop()
            .filter(|turn| turn.number == number)
            .ok_or(HistoryError::Invalid("export turn missing"))
    }

    pub fn remove_workspace(&self, id: u32) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM desktop_cli_choices WHERE chat IN (SELECT id FROM desktop_sessions WHERE workspace_id=?1)",[id])?;
        tx.execute(
            "UPDATE desktop_sessions SET workspace_id=NULL WHERE workspace_id=?1",
            [id],
        )?;
        tx.execute("DELETE FROM desktop_cli WHERE workspace_id=?1", [id])?;
        tx.execute("DELETE FROM desktop_verifiers WHERE workspace_id=?1", [id])?;
        changed(tx.execute("DELETE FROM desktop_workspaces WHERE id=?1", [id])?)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_session(&self, id: u32) -> Result<()> {
        let session = format!("chat-{id}");
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let blocked: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM ask_requests WHERE session_id=?1 AND state='streaming')
                OR EXISTS(SELECT 1 FROM permission_requests WHERE session_id=?1 AND state IN ('pending','approved'))
                OR EXISTS(SELECT 1 FROM task_executions WHERE session_id=?1 AND state IN ('running','verifying','recovering'))
                OR EXISTS(SELECT 1 FROM stop_hook_runs WHERE session_id=?1 AND state='running')
                OR EXISTS(SELECT 1 FROM native_effects WHERE session_id=?1 AND completed_at_ms IS NULL)
                OR EXISTS(SELECT 1 FROM desktop_cli_scratch JOIN permission_requests USING(request_id) WHERE session_id=?1)",
            [&session],|r|r.get(0))?;
        if blocked {
            return Err(HistoryError::Invalid("session requires resolution"));
        }
        // Transfer only the checkout registration and reviewed tip. A failed
        // deletion rolls back the transfer along with the rest of the chat.
        self.retain_worktrees(&session)?;
        changed(tx.execute("DELETE FROM desktop_sessions WHERE id=?1", [id])?)?;
        // Match the length-prefixed keys used by WriteBatch, never LIKE or a
        // prefix comparison (chat-1 and chat-10 can share the same content).
        tx.execute("DELETE FROM blob_refs WHERE owner_kind='artifact' AND (blob_hash,owner_key) IN (
             SELECT blob_hash,length(CAST(session_id AS BLOB))||':'||session_id||':'||turn_no||':'||
                    length(CAST(call_id AS BLOB))||':'||call_id FROM artifacts WHERE session_id=?1 AND blob_hash IS NOT NULL)",[&session])?;
        tx.execute("DELETE FROM blob_refs WHERE owner_kind='snapshot' AND (blob_hash,owner_key) IN (
             SELECT blob_hash,length(CAST(snapshot_id AS BLOB))||':'||snapshot_id||':'||target_index
             FROM snapshot_files JOIN snapshots USING(snapshot_id) WHERE session_id=?1 AND blob_hash IS NOT NULL)",[&session])?;
        if tx.table_exists(None, "desktop_redo")? {
            tx.execute("DELETE FROM blob_refs WHERE owner_kind='redo' AND (blob_hash,owner_key) IN (
                 SELECT blob_hash,length(CAST(session_id AS BLOB))||':'||session_id||':'||turn_no||':'||
                        length(CAST(path AS BLOB))||':'||path FROM desktop_redo WHERE session_id=?1 AND blob_hash IS NOT NULL)",[&session])?;
            tx.execute("DELETE FROM desktop_redo WHERE session_id=?1", [&session])?;
        }
        // Only stores that have hosted a code plan install the v12 tables.
        // Both v11 and v12 store events under the final name session_events.
        if tx.table_exists(None, "code_tasks")? {
            tx.execute("DELETE FROM code_steps WHERE run_id IN (SELECT run_id FROM code_tasks WHERE session_id=?1)",[&session])?;
            tx.execute("DELETE FROM code_tasks WHERE session_id=?1", [&session])?;
        }
        for table in [
            "desktop_summaries",
            "desktop_summary_parts",
            "desktop_changes",
            "desktop_undo",
            "desktop_worktrees",
            "session_events",
            "task_executions",
            "stop_hook_runs",
            "native_effects",
            "permission_requests",
            "snapshots",
            "ask_requests",
            "usage_snapshots",
            "artifacts",
            "turns",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE session_id=?1"),
                [&session],
            )?;
        }
        tx.execute(
            "DELETE FROM blobs WHERE blob_hash IN (SELECT hash FROM desktop_blob_gc)
            AND NOT EXISTS (SELECT 1 FROM blob_refs WHERE blob_hash=blobs.blob_hash)",
            [],
        )?;
        tx.commit()?;
        self.collect_session_blobs()
    }

    // A crash leaves a durable queue. Always re-check owners after acquiring
    // the writer lock: another session could have reused an orphan meanwhile.
    pub(super) fn collect_session_blobs(&self) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare(
                "SELECT hash,EXISTS(SELECT 1 FROM blob_refs WHERE blob_hash=hash)
                OR EXISTS(SELECT 1 FROM desktop_images WHERE blob_hash=hash) FROM desktop_blob_gc",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let key: String = row.get(0)?;
                let hash = blake3::Hash::from_hex(&key)
                    .map_err(|_| HistoryError::Invalid("invalid blob id"))?;
                if row.get::<_, bool>(1)? || self.blobs.remove_unreferenced(hash)? {
                    tx.execute("DELETE FROM desktop_blob_gc WHERE hash=?1", [key])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}
