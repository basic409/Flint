//! Desktop catalog data. Never append memory bodies to session events or summaries.
use super::{History, HistoryError, Result, SummaryBatch};
use flint_protocol::{WireU64, WorkspaceMemory, WorkspaceMemoryDraft};
use rusqlite::{OptionalExtension, Row, Transaction, params};

const MAX_ENTRIES: u32 = 32;
const TITLE_CHARS: usize = 96;
const CONTENT_CHARS: usize = 2048;

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    // Never recycle an ID: a delayed edit must not target a replacement entry.
    tx.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS workspace_memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id BETWEEN 1 AND 4294967295),
            workspace_id INTEGER NOT NULL REFERENCES desktop_workspaces(id) ON DELETE CASCADE,
            title TEXT NOT NULL CHECK(length(title) BETWEEN 1 AND {TITLE_CHARS}),
            category TEXT NOT NULL CHECK(category IN ('preference','architecture','pitfall','workflow')),
            content TEXT NOT NULL CHECK(length(content) BETWEEN 1 AND {CONTENT_CHARS}),
            pinned INTEGER NOT NULL CHECK(pinned IN (0,1)),
            enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
            updated_at INTEGER NOT NULL CHECK(updated_at>=0)
        ) STRICT;
        CREATE INDEX IF NOT EXISTS workspace_memories_priority
            ON workspace_memories(workspace_id,pinned DESC,updated_at DESC,id DESC);"
    ))?;
    Ok(())
}

fn memory(row: &Row<'_>) -> rusqlite::Result<WorkspaceMemory> {
    Ok(WorkspaceMemory {
        id: row.get(0)?,
        title: row.get(1)?,
        content: row.get(2)?,
        pinned: row.get(3)?,
        enabled: row.get(4)?,
        updated_at: WireU64(
            row.get::<_, i64>(5)?
                .try_into()
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
        ),
    })
}

fn sensitive(text: &str) -> bool {
    if SummaryBatch::sensitive_line(text) {
        return true;
    }
    let mut lower = text.to_ascii_lowercase();
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !"-_".contains(c))
        .any(|word| {
            word.starts_with(concat!("r", "k-"))
                || word.len() >= 12
                    && [concat!("ak", "ia"), concat!("as", "ia"), concat!("ey", "j")]
                        .iter()
                        .any(|prefix| word.starts_with(prefix))
        })
        || lower
            .split(|c: char| !c.is_ascii_hexdigit())
            .any(|s| s.len() >= 32)
    {
        return true;
    }
    // Check split markers without treating a whole paragraph as a single
    // high-entropy word.
    lower.retain(|c| !c.is_whitespace());
    [
        concat!("gh", "p_"),
        concat!("github_", "pat_"),
        concat!("gl", "pat-"),
        concat!("ai", "za"),
        concat!("gh", "o_"),
        concat!("gh", "u_"),
        concat!("gh", "s_"),
        concat!("gh", "r_"),
        concat!("xo", "xp-"),
        concat!("xo", "xa-"),
        concat!("xo", "xr-"),
        concat!("xo", "xs-"),
        concat!("xo", "xb-"),
        concat!("-----be", "gin"),
    ]
    .iter()
    .any(|prefix| lower.contains(prefix))
}

impl History {
    /// Enforce the storage boundary even for callers outside desktop IPC.
    pub fn valid_workspace_memory_text(title: &str, content: &str) -> bool {
        if !(title.len() <= TITLE_CHARS * 4
            && content.len() <= CONTENT_CHARS * 4
            && !title.trim().is_empty()
            && !content.trim().is_empty()
            && title.chars().count() <= TITLE_CHARS
            && content.chars().count() <= CONTENT_CHARS
            && !title.chars().any(char::is_control)
            && !content
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            && !title.chars().chain(content.chars()).any(|c| {
                matches!(
                    c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}' | '\u{feff}'
                )
            }))
        {
            return false;
        }
        // Apply the same checks even to direct storage callers. A marker can
        // straddle fields or Unicode line separators, including indentation.
        let flatten = |s: &str| {
            s.split(['\n', '\r', '\t', '\u{2028}', '\u{2029}'])
                .map(str::trim)
                .collect::<String>()
        };
        if sensitive(title) || sensitive(content) {
            return false;
        }
        let flat = flatten(content);
        (flat == content || !sensitive(&flat)) && !sensitive(&(flatten(title) + &flat))
    }

    pub fn workspace_memories(&self, workspace: u32) -> Result<Vec<WorkspaceMemory>> {
        // Read-only inspection of an old catalog must not trigger a migration.
        if !self.db.table_exists(None, "workspace_memories")? {
            return Ok(Vec::new());
        }
        let mut query = self.db.prepare_cached(
            "SELECT id,title,content,pinned,enabled,updated_at
             FROM workspace_memories WHERE workspace_id=?1
             ORDER BY pinned DESC,updated_at DESC,id DESC LIMIT ?2",
        )?;
        Ok(query
            .query_map(params![workspace, MAX_ENTRIES], memory)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn upsert_workspace_memory(
        &self,
        workspace: u32,
        id: Option<u32>,
        draft: &WorkspaceMemoryDraft,
        now_ms: u64,
    ) -> Result<WorkspaceMemory> {
        if !Self::valid_workspace_memory_text(&draft.title, &draft.content) {
            return Err(HistoryError::Invalid("invalid memory text"));
        }
        let now_ms = i64::try_from(now_ms).map_err(|_| HistoryError::Invalid("memory time"))?;
        // A single write statement serializes the capacity check with insertion.
        // Updating at capacity remains possible and never falls back to insertion.
        let (sql, last) = if let Some(id) = id {
            (
                "UPDATE workspace_memories SET title=?2,content=?3,pinned=?4,
                 enabled=?5,updated_at=?6 WHERE workspace_id=?1 AND id=?7
              RETURNING id,title,content,pinned,enabled,updated_at",
                id,
            )
        } else {
            // Legacy catalogs require a category without a default. Supply it
            // only on insert so edits preserve existing values for older clients.
            ("INSERT INTO workspace_memories(workspace_id,title,category,content,pinned,enabled,updated_at)
              SELECT ?1,?2,'preference',?3,?4,?5,?6
              WHERE (SELECT count(*) FROM workspace_memories WHERE workspace_id=?1) < ?7
              RETURNING id,title,content,pinned,enabled,updated_at", MAX_ENTRIES)
        };
        self.db
            .query_row(
                sql,
                params![
                    workspace,
                    draft.title,
                    draft.content,
                    draft.pinned,
                    draft.enabled,
                    now_ms,
                    last
                ],
                memory,
            )
            .optional()?
            .ok_or(HistoryError::Invalid(
                "unknown memory or memory limit reached",
            ))
    }

    pub fn delete_workspace_memory(&self, workspace: u32, id: u32) -> Result<()> {
        if self.db.execute(
            "DELETE FROM workspace_memories WHERE workspace_id=?1 AND id=?2",
            params![workspace, id],
        )? != 1
        {
            return Err(HistoryError::Invalid("unknown memory"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_rejects_split_markers_before_any_write() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = History::open(root.path())?;
        db.init_desktop()?;
        let workspace = db.add_workspace("project", "project")?.workspace_id;
        for (title, content) in [
            ("to", "ken = sample"),
            ("gh", "s_sample"),
            ("note", "gh\u{2028}  u_sample"),
            ("note", "value\nrk-sample"),
            ("note", "api\u{2029} key"),
            ("note", "unsafe\u{061c}direction"),
            ("note", "soft\u{ad}hyphen"),
        ] {
            let draft = WorkspaceMemoryDraft {
                title: title.into(),
                content: content.into(),
                pinned: false,
                enabled: false,
            };
            assert!(matches!(
                db.upsert_workspace_memory(workspace, None, &draft, 1),
                Err(HistoryError::Invalid("invalid memory text"))
            ));
        }
        assert!(db.workspace_memories(workspace)?.is_empty());
        Ok(())
    }

    #[test]
    fn legacy_categories_survive_edits_without_becoming_required_input() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = History::open(root.path())?;
        db.init_desktop()?;
        let workspace = db.add_workspace("project", "project")?.workspace_id;
        db.db.execute(
            "INSERT INTO workspace_memories VALUES(42,?1,'old','pitfall','detail',1,0,123)",
            [workspace],
        )?;
        db.init_desktop()?;
        let notes = db.workspace_memories(workspace)?;
        assert_eq!(notes[0].content, "detail");
        assert!(notes[0].pinned && !notes[0].enabled);
        let draft = WorkspaceMemoryDraft {
            title: "edited".into(),
            content: "updated detail".into(),
            pinned: false,
            enabled: true,
        };
        let edited = db.upsert_workspace_memory(workspace, Some(42), &draft, 124)?;
        assert_eq!(edited.content, draft.content);
        let category: String = db.db.query_row(
            "SELECT category FROM workspace_memories WHERE id=42",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(category, "pitfall");
        assert!(db.upsert_workspace_memory(workspace, None, &draft, 125)?.id > 42);
        Ok(())
    }

    #[test]
    fn old_desktop_catalog_upgrades_in_place_without_changing_chat_bindings() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = History::open(root.path())?;
        db.db.execute_batch(
            "CREATE TABLE desktop_workspaces (
                id INTEGER PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE) STRICT;
             CREATE TABLE desktop_sessions (
                id INTEGER PRIMARY KEY, workspace_id INTEGER REFERENCES desktop_workspaces(id)) STRICT;
             INSERT INTO desktop_workspaces VALUES(7,'old','project');
             INSERT INTO desktop_sessions VALUES(12,7);"
        )?;
        drop(db);
        let reader = History::read_only(root.path())?;
        assert!(reader.workspace_memories(7)?.is_empty());
        assert!(!reader.db.table_exists(None, "workspace_memories")?);
        drop(reader);

        let db = History::open(root.path())?;
        db.init_desktop()?;
        let mut draft = WorkspaceMemoryDraft {
            title: "使用事务".into(),
            content: "不要分开提交".into(),
            pinned: false,
            enabled: true,
        };
        let saved = db.upsert_workspace_memory(7, None, &draft, 123)?;
        draft.content = concat!("to", "ken", "=", "sample").into();
        assert!(
            db.upsert_workspace_memory(7, Some(saved.id), &draft, 124)
                .is_err()
        );
        db.init_desktop()?;
        assert_eq!(db.chat_workspace(12)?, Some(7));
        let entries = db.workspace_memories(7)?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].content, saved.content);
        assert_eq!(entries[0].updated_at, WireU64(123));
        Ok(())
    }
}
