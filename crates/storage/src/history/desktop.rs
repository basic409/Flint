//! Only the desktop owner opens this catalog. Empty chats survive a restart.
use super::HistoryError;
use super::{History, Result, WorktreeRecord};
use flint_protocol::{
    AgentMode, ChatSession, CliEngineProfile, DesktopSettings, ModelRef, ReasoningEffort,
    StopHookPresetInfo, WireU64, Workspace, WorkspaceRuntimeEnv,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

/// Local registration only. Never accepted from desktop IPC or model output.
#[derive(Debug, PartialEq, Eq)]
pub enum CliAdapter {
    Ask,
    Review,
    CodexLocal { port: u16, model: String },
}

impl CliAdapter {
    pub fn codex_local(port: u16, model: &str) -> Result<Self> {
        if port < 1024
            || model.is_empty()
            || model.len() > 128
            || !model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
        {
            return Err(HistoryError::Invalid("invalid local Codex route"));
        }
        Ok(Self::CodexLocal {
            port,
            model: model.to_owned(),
        })
    }

    pub fn worktree(&self) -> bool {
        !matches!(self, Self::Ask)
    }
}

impl From<bool> for CliAdapter {
    fn from(worktree: bool) -> Self {
        if worktree { Self::Review } else { Self::Ask }
    }
}

fn effort(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Option<ReasoningEffort>> {
    row.get::<_, Option<String>>(column)?
        .map(|value| {
            serde_json::from_str(&value).map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    column,
                    rusqlite::types::Type::Text,
                    Box::new(err),
                )
            })
        })
        .transpose()
}

fn decode_mode(raw: Option<String>) -> Result<Option<AgentMode>> {
    raw.map(|s| serde_json::from_str(&s).map_err(|_| HistoryError::Invalid("invalid chat policy")))
        .transpose()
}

fn workspace(row: &rusqlite::Row<'_>) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        cli: None,
        workspace_id: row.get(0)?,
        name: row.get(1)?,
        root_path: row.get(2)?,
        alias: row.get(3)?,
    })
}

impl History {
    pub fn init_desktop(&self) -> Result<()> {
        self.stop_search_check();
        let tx = self.db.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS desktop_workspaces (
                id INTEGER PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_sessions (id INTEGER PRIMARY KEY) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_summaries (
                session_id TEXT PRIMARY KEY, through_no INTEGER NOT NULL,
                request_id TEXT NOT NULL REFERENCES usage_snapshots(request_id),
                body TEXT NOT NULL,
                FOREIGN KEY(session_id,through_no) REFERENCES turns(session_id,turn_no)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_summary_parts (
                session_id TEXT PRIMARY KEY, turn_no INTEGER NOT NULL,
                next_byte INTEGER NOT NULL CHECK(next_byte>0),
                request_id TEXT NOT NULL REFERENCES usage_snapshots(request_id),
                body TEXT NOT NULL,
                FOREIGN KEY(session_id,turn_no) REFERENCES turns(session_id,turn_no)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_stop_hooks (
                workspace_id INTEGER PRIMARY KEY REFERENCES desktop_workspaces(id) ON DELETE CASCADE,
                preset TEXT NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_verifiers (
                workspace_id INTEGER PRIMARY KEY REFERENCES desktop_workspaces(id),
                directory TEXT NOT NULL, build BLOB NOT NULL CHECK(length(build)=32),
                test BLOB NOT NULL CHECK(length(test)=32)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_cli (
                workspace_id INTEGER PRIMARY KEY REFERENCES desktop_workspaces(id),
                directory TEXT NOT NULL, digest BLOB NOT NULL CHECK(length(digest)=32)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_cli_engines (
                id TEXT PRIMARY KEY, profile TEXT NOT NULL, digest BLOB NOT NULL CHECK(length(digest)=32)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_cli_choices (
                chat INTEGER PRIMARY KEY REFERENCES desktop_sessions(id) ON DELETE CASCADE) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_cli_scratch (
                request_id TEXT PRIMARY KEY REFERENCES permission_requests(request_id),
                nonce BLOB NOT NULL UNIQUE CHECK(length(nonce)=16),
                identity BLOB NOT NULL CHECK(length(identity)=32),
                deferrals INTEGER NOT NULL DEFAULT 0) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_prompt_prefixes (
                sequence INTEGER PRIMARY KEY REFERENCES usage_snapshots(sequence) ON DELETE CASCADE,
                session_id TEXT NOT NULL, role TEXT NOT NULL, route TEXT NOT NULL,
                system BLOB NOT NULL, rules BLOB NOT NULL, tools BLOB NOT NULL,
                changes TEXT NOT NULL) STRICT;
             CREATE INDEX IF NOT EXISTS desktop_previous_prefix ON desktop_prompt_prefixes(session_id,role,sequence);
             CREATE INDEX IF NOT EXISTS snapshots_by_session_time
                ON snapshots(session_id, created_at_ms DESC, snapshot_id DESC);
             CREATE TABLE IF NOT EXISTS desktop_changes (
                session_id TEXT NOT NULL, turn_no INTEGER NOT NULL, path TEXT NOT NULL,
                original TEXT NOT NULL REFERENCES snapshots(snapshot_id),
                latest TEXT NOT NULL REFERENCES snapshots(snapshot_id),
                expected BLOB, diff_id TEXT NOT NULL, revisions INTEGER NOT NULL,
                PRIMARY KEY(session_id,turn_no,path),
                FOREIGN KEY(session_id,turn_no) REFERENCES turns(session_id,turn_no)) STRICT;
             CREATE INDEX IF NOT EXISTS desktop_change_page
                ON desktop_changes(session_id,turn_no DESC,path,diff_id);
             CREATE INDEX IF NOT EXISTS live_permissions
                ON permission_requests(state,operation) WHERE state IN ('pending','approved');
             CREATE INDEX IF NOT EXISTS live_hook_runs
                ON stop_hook_runs(state) WHERE state='running';
             CREATE TABLE IF NOT EXISTS desktop_undo (
                session_id TEXT NOT NULL, turn_no INTEGER NOT NULL, completed INTEGER NOT NULL,
                PRIMARY KEY(session_id,turn_no)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_redo (
                session_id TEXT NOT NULL, turn_no INTEGER NOT NULL, path TEXT NOT NULL,
                existed INTEGER NOT NULL CHECK(existed IN (0,1)),
                read_only INTEGER NOT NULL CHECK(read_only IN (0,1)),
                byte_len INTEGER NOT NULL CHECK(byte_len >= 0),
                inline_bytes BLOB, blob_hash TEXT REFERENCES blobs(blob_hash),
                restored_stamp BLOB,
                PRIMARY KEY(session_id,turn_no,path),
                FOREIGN KEY(session_id,turn_no) REFERENCES turns(session_id,turn_no)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_session_checkouts (
                session_id TEXT PRIMARY KEY, claimed_turn TEXT,
                repository TEXT NOT NULL, checkout TEXT NOT NULL UNIQUE,
                branch TEXT NOT NULL UNIQUE, base_commit TEXT NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_worktrees (
                session_id TEXT NOT NULL, turn_no INTEGER NOT NULL,
                repository TEXT NOT NULL, checkout TEXT NOT NULL UNIQUE,
                branch TEXT NOT NULL UNIQUE, base_commit TEXT NOT NULL,
                PRIMARY KEY(session_id,turn_no),
                FOREIGN KEY(session_id,turn_no) REFERENCES turns(session_id,turn_no)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_git_actions (
                seq INTEGER PRIMARY KEY, request_id TEXT NOT NULL UNIQUE
                  REFERENCES permission_requests(request_id) ON DELETE CASCADE,
                before_head TEXT NOT NULL, after_head TEXT, finished_at_ms INTEGER) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_retained_worktrees (
                branch TEXT PRIMARY KEY, repository TEXT NOT NULL, checkout TEXT NOT NULL UNIQUE,
                base_commit TEXT NOT NULL, head TEXT NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_mcp (
                id TEXT PRIMARY KEY, workspace_id INTEGER REFERENCES desktop_workspaces(id) ON DELETE CASCADE,
                data TEXT NOT NULL, digest BLOB NOT NULL CHECK(length(digest)=32),
                approval TEXT UNIQUE NOT NULL REFERENCES permission_requests(request_id)) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_workspace_runtime_env (
                workspace_id INTEGER PRIMARY KEY REFERENCES desktop_workspaces(id) ON DELETE CASCADE,
                data TEXT NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_settings (id INTEGER PRIMARY KEY CHECK (id=1), data TEXT NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_secrets (provider_id TEXT PRIMARY KEY, protected BLOB NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS desktop_choices (
                chat INTEGER PRIMARY KEY REFERENCES desktop_sessions(id) ON DELETE CASCADE,
                provider_id TEXT NOT NULL, model_id TEXT NOT NULL) STRICT;"
        )?;
        tx.execute_batch(super::events::TURN_INDEX)?;
        // Both old catalogs and fresh installations use the same migration path.
        if !tx.column_exists(None, "desktop_cli_choices", "profile_id")? {
            tx.execute_batch("ALTER TABLE desktop_cli_choices ADD COLUMN profile_id TEXT REFERENCES desktop_cli_engines(id) ON DELETE CASCADE")?;
        }
        if !tx.column_exists(None, "desktop_sessions", "workspace_id")? {
            tx.execute_batch("ALTER TABLE desktop_sessions ADD COLUMN workspace_id INTEGER REFERENCES desktop_workspaces(id)")?;
        }
        if !tx.column_exists(None, "desktop_sessions", "mode")? {
            tx.execute_batch("ALTER TABLE desktop_sessions ADD COLUMN mode TEXT")?;
        }
        if !tx.column_exists(None, "desktop_sessions", "planner")? {
            tx.execute_batch(
                "ALTER TABLE desktop_sessions ADD COLUMN planner INTEGER NOT NULL DEFAULT 0 CHECK(planner IN (0,1))",
            )?;
        }
        if !tx.column_exists(None, "desktop_sessions", "trim_through")? {
            tx.execute_batch(
                "ALTER TABLE desktop_sessions ADD COLUMN trim_through INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        if !tx.column_exists(None, "desktop_choices", "effort")? {
            tx.execute_batch("ALTER TABLE desktop_choices ADD COLUMN effort TEXT")?;
        }
        if !tx.column_exists(None, "desktop_cli", "worktree")? {
            tx.execute_batch(
                "ALTER TABLE desktop_cli ADD COLUMN worktree INTEGER NOT NULL DEFAULT 0 CHECK(worktree IN (0,1))",
            )?;
        }
        if !tx.column_exists(None, "desktop_cli", "codex_local")? {
            tx.execute_batch("ALTER TABLE desktop_cli ADD COLUMN codex_local TEXT")?;
        }
        // Keep the approved JSON byte-for-byte, including rows predating SSE.
        if !tx.column_exists(None, "desktop_mcp", "transport")? {
            tx.execute_batch(
                "ALTER TABLE desktop_mcp ADD COLUMN transport TEXT NOT NULL DEFAULT 'stdio'
                 CHECK(transport IN ('stdio','sse'))",
            )?;
        }
        if !tx.column_exists(None, "desktop_mcp", "disabled_tools")? {
            tx.execute_batch(
                "ALTER TABLE desktop_mcp ADD COLUMN disabled_tools TEXT NOT NULL DEFAULT '[]'",
            )?;
        }
        super::sessions::migrate(&tx)?;
        super::search::migrate(&tx)?;
        super::images::migrate(&tx)?;
        super::memory::migrate(&tx)?;
        tx.commit()?;
        self.search_index.replace(super::search::Index::Unchecked);
        self.collect_session_blobs()?;
        Ok(())
    }

    /// An empty chat has no Ask journal entry yet. Keep the reservation
    /// separate until its first task owns a real turn number.
    pub fn reserve_session_checkout(&self, session: &str, tree: &WorktreeRecord) -> Result<()> {
        if self.db.execute(
            "INSERT INTO desktop_session_checkouts(session_id,repository,checkout,branch,base_commit)
             SELECT ?1,?2,?3,?4,?5 FROM desktop_sessions WHERE 'chat-'||id=?1
             AND NOT EXISTS(SELECT 1 FROM ask_requests WHERE session_id=?1)",
            params![session, tree.repository, tree.checkout, tree.branch, tree.base_commit],
        )? != 1 {
            return Err(HistoryError::Invalid("invalid empty chat"));
        }
        Ok(())
    }

    /// Release only the unclaimed reservation that was safely rolled back.
    pub fn cancel_checkout(&self, session: &str, branch: &str) -> Result<()> {
        if self.db.execute(
            "DELETE FROM desktop_session_checkouts WHERE session_id=?1 AND branch=?2 AND claimed_turn IS NULL",
            params![session, branch],
        )? != 1 {
            return Err(HistoryError::Invalid("invalid checkout reservation"));
        }
        Ok(())
    }

    pub fn pending_checkout(&self, session: &str) -> Result<Option<WorktreeRecord>> {
        Ok(self
            .db
            .query_row(
                "SELECT repository,checkout,branch,base_commit FROM desktop_session_checkouts
             WHERE session_id=?1 AND claimed_turn IS NULL",
                [session],
                |row| {
                    Ok(WorktreeRecord {
                        repository: row.get(0)?,
                        checkout: row.get(1)?,
                        branch: row.get(2)?,
                        base_commit: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn claim_checkout(&self, session: &str, turn: &str, record: &WorktreeRecord) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "UPDATE desktop_session_checkouts SET claimed_turn=?2
             WHERE session_id=?1 AND claimed_turn IS NULL AND repository=?3 AND checkout=?4
             AND branch=?5 AND base_commit=?6",
            params![
                session,
                turn,
                record.repository,
                record.checkout,
                record.branch,
                record.base_commit
            ],
        )? != 1
        {
            return Err(HistoryError::Invalid("checkout already claimed"));
        }
        self.reserve_desktop_worktree(session, turn, record)?;
        tx.commit()?;
        Ok(())
    }

    pub fn owns_session_checkout(&self, session: &str, turn: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_session_checkouts WHERE session_id=?1 AND claimed_turn=?2)",
            params![session, turn], |row| row.get(0))?)
    }

    /// Reserve the exact checkout before spawning Git. An interrupted creation
    /// leaves a record for inspection, never an instruction to repeat checkout.
    pub fn reserve_desktop_worktree(
        &self,
        session: &str,
        turn: &str,
        tree: &WorktreeRecord,
    ) -> Result<()> {
        if self.db.execute(
            "INSERT INTO desktop_worktrees(session_id,turn_no,repository,checkout,branch,base_commit)
             SELECT session_id,turn_no,?3,?4,?5,?6 FROM ask_requests
             WHERE session_id=?1 AND stream_turn=?2 AND state='streaming'",
            params![session, turn, tree.repository, tree.checkout, tree.branch, tree.base_commit],
        )? != 1 {
            return Err(HistoryError::Invalid("inactive desktop worktree owner"));
        }
        Ok(())
    }

    pub fn desktop_worktree(&self, session: &str, turn: &str) -> Result<Option<WorktreeRecord>> {
        Ok(self
            .db
            .query_row(
                "SELECT w.repository,w.checkout,w.branch,w.base_commit FROM desktop_worktrees w
             JOIN ask_requests r USING(session_id,turn_no)
             WHERE r.session_id=?1 AND r.stream_turn=?2",
                params![session, turn],
                |row| {
                    Ok(WorktreeRecord {
                        repository: row.get(0)?,
                        checkout: row.get(1)?,
                        branch: row.get(2)?,
                        base_commit: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Compare adjacent sends for the same role, even across daemon restarts.
    /// A stable local prefix does not explain a provider-side miss.
    pub fn record_prompt_prefix(
        &self,
        request_id: &str,
        route: &str,
        [system, rules, tools]: [&[u8; 32]; 3],
    ) -> Result<()> {
        if self.db.execute(
            "WITH current AS (
                SELECT sequence, session_id, json_extract(snapshot_json,'$.role') AS role
                FROM usage_snapshots WHERE request_id=?1
            ), previous AS (
                SELECT p.* FROM desktop_prompt_prefixes p JOIN current c USING(session_id,role)
                WHERE p.sequence<c.sequence ORDER BY p.sequence DESC LIMIT 1
            )
            INSERT INTO desktop_prompt_prefixes(sequence,session_id,role,route,system,rules,tools,changes)
            SELECT c.sequence,c.session_id,c.role,?2,?3,?4,?5,
              CASE WHEN p.sequence IS NULL THEN 'initial'
                   WHEN p.route=?2 AND p.system=?3 AND p.rules=?4 AND p.tools=?5 THEN 'unchanged'
                   ELSE rtrim(iif(p.route<>?2,'route,','') || iif(p.system<>?3,'system,','') ||
                              iif(p.rules<>?4,'rules,','') || iif(p.tools<>?5,'tools,',''), ',') END
            FROM current c LEFT JOIN previous p USING(session_id,role)",
            params![request_id, route, system, rules, tools],
        )? != 1 {
            return Err(HistoryError::UsageIdentity);
        }
        Ok(())
    }

    /// A saved preference is independent of executable registration and approval.
    pub fn set_stop_hook_preset(
        &self,
        workspace: u32,
        preset: Option<&StopHookPresetInfo>,
    ) -> Result<()> {
        if let Some(preset) = preset {
            let data = serde_json::to_string(preset)
                .map_err(|_| HistoryError::Invalid("invalid verification preset"))?;
            self.db.execute(
                "INSERT INTO desktop_stop_hooks(workspace_id,preset) VALUES (?1,?2)
                 ON CONFLICT(workspace_id) DO UPDATE SET preset=excluded.preset",
                params![workspace, data],
            )?;
        } else {
            self.db.execute(
                "DELETE FROM desktop_stop_hooks WHERE workspace_id=?1",
                [workspace],
            )?;
        }
        Ok(())
    }

    pub fn stop_hook_preset(&self, workspace: u32) -> Result<Option<StopHookPresetInfo>> {
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT preset FROM desktop_stop_hooks WHERE workspace_id=?1",
                [workspace],
                |row| row.get(0),
            )
            .optional()?;
        data.map(|data| {
            serde_json::from_str(&data)
                .map_err(|_| HistoryError::Invalid("invalid verification preset"))
        })
        .transpose()
    }

    /// Host registration only. Desktop settings and model tools cannot modify this table.
    pub fn register_verifiers(
        &self,
        workspace: u32,
        directory: &str,
        images: [[u8; 32]; 2],
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO desktop_verifiers(workspace_id,directory,build,test) VALUES (?1,?2,?3,?4)
             ON CONFLICT(workspace_id) DO UPDATE SET directory=excluded.directory,build=excluded.build,test=excluded.test",
            params![workspace,directory,images[0],images[1]],
        )?;
        Ok(())
    }

    pub fn verifiers(&self, workspace: u32) -> Result<Option<(String, [[u8; 32]; 2])>> {
        Ok(self
            .db
            .query_row(
                "SELECT directory,build,test FROM desktop_verifiers WHERE workspace_id=?1",
                [workspace],
                |row| Ok((row.get(0)?, [row.get(1)?, row.get(2)?])),
            )
            .optional()?)
    }

    /// Always derive the parent from the open private store. Journal entries
    /// contain fixed-size identifiers, never paths supplied by a CLI.
    pub fn cli_scratch_root(&self) -> std::io::Result<&std::path::Path> {
        self.db
            .path()
            .map(std::path::Path::new)
            .and_then(std::path::Path::parent)
            .filter(|p| p.is_absolute() && self.blobs.writable)
            .ok_or_else(|| std::io::ErrorKind::InvalidInput.into())
    }

    /// Commit before spawning. Only the consumed launch for this live turn
    /// can own a home, independently of other sessions in the same store.
    pub fn record_cli_scratch(
        &self,
        request: &str,
        nonce: &[u8; 16],
        identity: &[u8; 32],
    ) -> Result<()> {
        if self.db.execute(
            "INSERT INTO desktop_cli_scratch(request_id,nonce,identity)
             SELECT p.request_id,?2,?3 FROM permission_requests p
             JOIN ask_requests a ON a.session_id=p.session_id
                AND a.stream_task=p.task_id AND a.stream_turn=p.turn_id
             WHERE p.request_id=?1 AND p.operation='cli_codex'
                AND p.state='consumed' AND a.state='streaming'",
            params![request, nonce, identity],
        )? != 1
        {
            return Err(HistoryError::Invalid("no active Codex launch"));
        }
        Ok(())
    }

    /// Called under the exclusive desktop lease after interruption recovery.
    /// Bound startup work and release the statement before any filesystem IO.
    pub fn pending_cli_scratch(&self) -> Result<Vec<([u8; 16], [u8; 32])>> {
        let mut query = self.db.prepare(
            "SELECT s.nonce,s.identity FROM desktop_cli_scratch s
             JOIN permission_requests p USING(request_id)
             JOIN ask_requests a ON a.session_id=p.session_id
                AND a.stream_task=p.task_id AND a.stream_turn=p.turn_id
             WHERE p.operation='cli_codex' AND p.state='consumed' AND a.state<>'streaming'
             ORDER BY s.deferrals,s.rowid DESC LIMIT 32",
        )?;
        Ok(query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Retain unresolved identities, rotating them behind untried records
    /// so that persistent conflicts cannot monopolize the recovery budget.
    pub fn finish_cli_scratch(
        &self,
        nonce: &[u8; 16],
        identity: &[u8; 32],
        removed: bool,
    ) -> Result<()> {
        let sql = if removed {
            "DELETE FROM desktop_cli_scratch WHERE nonce=?1 AND identity=?2"
        } else {
            "UPDATE desktop_cli_scratch SET deferrals=deferrals+1 WHERE nonce=?1 AND identity=?2"
        };
        if self.db.execute(sql, params![nonce, identity])? != 1 {
            return Err(HistoryError::Invalid("Codex home identity changed"));
        }
        Ok(())
    }

    pub fn register_cli(&self, workspace: u32, directory: &str, digest: [u8; 32]) -> Result<()> {
        self.register_cli_adapter(workspace, directory, digest, false)
    }

    pub fn register_cli_adapter(
        &self,
        workspace: u32,
        directory: &str,
        digest: [u8; 32],
        adapter: impl Into<CliAdapter>,
    ) -> Result<()> {
        let adapter = adapter.into();
        let worktree = adapter.worktree();
        let route = if let CliAdapter::CodexLocal { port, model } = adapter {
            CliAdapter::codex_local(port, &model)?;
            Some(format!("{port}:{model}"))
        } else {
            None
        };
        let tx = self.db.unchecked_transaction()?;
        // A prior choice of question-only transport is never an opt-in to
        // workspace access. Changing contracts requires an explicit reselection.
        tx.execute(
            "DELETE FROM desktop_cli_choices WHERE profile_id IS NULL AND chat IN (
                SELECT s.id FROM desktop_sessions s JOIN desktop_cli c USING(workspace_id)
                WHERE s.workspace_id=?1 AND (c.worktree<>?2 OR c.codex_local IS NOT ?3))",
            params![workspace, worktree, route],
        )?;
        tx.execute(
            "INSERT INTO desktop_cli(workspace_id,directory,digest,worktree,codex_local) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(workspace_id) DO UPDATE SET directory=excluded.directory,digest=excluded.digest,
             worktree=excluded.worktree,codex_local=excluded.codex_local",
            params![workspace, directory, digest, worktree, route],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn cli_adapter(&self, workspace: u32) -> Result<CliAdapter> {
        let worktree = self.cli_uses_worktree(workspace)?;
        if self.db.column_exists(None, "desktop_cli", "codex_local")? {
            let value: Option<String> = self.db.query_row(
                "SELECT codex_local FROM desktop_cli WHERE workspace_id=?1",
                [workspace],
                |row| row.get(0),
            )?;
            if let Some(route) = value {
                let invalid = || HistoryError::Invalid("invalid local Codex registration");
                let (port, model) = route
                    .split_once(':')
                    .filter(|_| worktree)
                    .ok_or_else(invalid)?;
                return CliAdapter::codex_local(port.parse().map_err(|_| invalid())?, model);
            }
        }
        Ok(worktree.into())
    }

    pub fn cli_uses_worktree(&self, workspace: u32) -> Result<bool> {
        // cli-status also runs read-only against unmigrated catalogs.
        if !self.db.column_exists(None, "desktop_cli", "worktree")? {
            return Ok(false);
        }
        Ok(self.db.query_row(
            "SELECT worktree FROM desktop_cli WHERE workspace_id=?1",
            [workspace],
            |row| row.get(0),
        )?)
    }

    pub fn cli(&self, workspace: u32) -> Result<Option<(String, [u8; 32])>> {
        Ok(self
            .db
            .query_row(
                "SELECT directory,digest FROM desktop_cli WHERE workspace_id=?1",
                [workspace],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// List registrations without loading adapter paths or image digests into
    /// the desktop catalog. The desktop owner bounds the project count.
    pub fn cli_workspaces(&self) -> Result<std::collections::HashSet<u32>> {
        let mut query = self
            .db
            .prepare_cached("SELECT workspace_id FROM desktop_cli")?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // A role must never follow a changed executable, even if its ID is reused.
    fn detach_cli_roles(tx: &rusqlite::Transaction<'_>, id: &str) -> Result<()> {
        tx.execute(
            "UPDATE desktop_sessions SET planner=0 WHERE planner=1 AND EXISTS (
                SELECT 1 FROM desktop_settings WHERE data->>'$.routing.planner_cli'=?1
                   OR data->>'$.routing.executor_cli'=?1)",
            [id],
        )?;
        for field in ["planner_cli", "executor_cli", "summarizer_cli"] {
            tx.execute(
                "UPDATE desktop_settings SET data=json_remove(data,?1)
                 WHERE json_extract(data,?1)=?2",
                params![format!("$.routing.{field}"), id],
            )?;
        }
        Ok(())
    }

    /// The digest never crosses desktop IPC. Invalidate existing bindings when
    /// the program or its arguments change, even if the profile ID is reused.
    pub fn save_cli_engine(&self, profile: &CliEngineProfile, digest: [u8; 32]) -> Result<()> {
        let data = serde_json::to_string(profile)
            .map_err(|_| HistoryError::Invalid("invalid CLI profile"))?;
        // Reserve the writer before comparing the digest and invalidating bindings.
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let changed = tx.query_row(
            "SELECT NOT ?2 OR EXISTS(SELECT 1 FROM desktop_cli_engines WHERE id=?1 AND
              (digest<>?3 OR profile->>'program'<>?4 OR profile->>'kind'<>?5->>'kind'
               OR profile->>'args'<>?5->>'args'))",
            params![profile.id, profile.enabled, digest, profile.program, data],
            |row| row.get::<_, bool>(0),
        )?;
        if changed {
            tx.execute(
                "DELETE FROM desktop_cli_choices WHERE profile_id=?1",
                [&profile.id],
            )?;
            Self::detach_cli_roles(&tx, &profile.id)?;
        }
        tx.execute(
            "INSERT INTO desktop_cli_engines VALUES(?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET profile=excluded.profile,digest=excluded.digest",
            params![profile.id, data, digest],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_cli_engine(&self, id: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        Self::detach_cli_roles(&tx, id)?;
        tx.execute("DELETE FROM desktop_cli_engines WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn cli_engine(&self, id: &str) -> Result<Option<(CliEngineProfile, [u8; 32])>> {
        let row = self
            .db
            .query_row(
                "SELECT profile,digest FROM desktop_cli_engines WHERE id=?1",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(data, digest)| {
            let profile = serde_json::from_str(&data)
                .map_err(|_| HistoryError::Invalid("invalid CLI profile"))?;
            Ok((profile, digest))
        })
        .transpose()
    }

    pub fn chat_cli_engine(&self, id: u32) -> Result<Option<String>> {
        Ok(self.db.query_row(
            "SELECT (SELECT profile_id FROM desktop_cli_choices WHERE chat=?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn select_chat_cli_engine(&self, id: u32, profile_id: Option<&str>) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if let Some(profile) = profile_id {
            if tx.execute(
                "INSERT INTO desktop_cli_choices(chat,profile_id)
                 SELECT ?1,id FROM desktop_cli_engines WHERE id=?2 AND profile->>'enabled'=1
                 ON CONFLICT(chat) DO UPDATE SET profile_id=excluded.profile_id",
                params![id, profile],
            )? != 1
            {
                return Err(HistoryError::Invalid("CLI unavailable"));
            }
            tx.execute("UPDATE desktop_sessions SET planner=0 WHERE id=?1", [id])?;
        } else {
            tx.execute("DELETE FROM desktop_cli_choices WHERE chat=?1", [id])?;
        }
        // Retain the last BYOK selection for a switch back.
        tx.commit()?;
        Ok(())
    }

    pub fn chat_uses_cli(&self, id: u32) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_cli_choices WHERE chat=?1)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn select_cli(&self, id: u32) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "INSERT INTO desktop_cli_choices(chat)
             SELECT id FROM desktop_sessions JOIN desktop_cli USING(workspace_id)
             WHERE id=?1 ON CONFLICT(chat) DO UPDATE SET profile_id=NULL",
            [id],
        )? != 1
        {
            return Err(HistoryError::Invalid("no registered CLI"));
        }
        tx.execute("DELETE FROM desktop_choices WHERE chat=?1", [id])?;
        tx.execute("UPDATE desktop_sessions SET planner=0 WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// An outstanding launch approval cannot survive switching out of the matrix.
    pub fn chat_uses_planner(&self, id: u32) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT planner FROM desktop_sessions WHERE id=?1",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn select_chat_planner(&self, id: u32, enabled: bool) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "UPDATE desktop_sessions SET planner=?2 WHERE id=?1",
            params![id, enabled],
        )? != 1
        {
            return Err(HistoryError::Invalid("unknown session"));
        }
        if enabled {
            tx.execute("DELETE FROM desktop_cli_choices WHERE chat=?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn workspace_query(&self) -> Result<&'static str> {
        // cli-status can open a read-only catalog before the desktop migrates it.
        if self.db.column_exists(None, "desktop_workspaces", "alias")? {
            Ok("SELECT id,name,root_path,alias FROM desktop_workspaces")
        } else {
            Ok("SELECT id,name,root_path,NULL FROM desktop_workspaces")
        }
    }

    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        let mut query = self
            .db
            .prepare_cached(&format!("{} ORDER BY id DESC", self.workspace_query()?))?;
        Ok(query
            .query_map([], workspace)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The initialized desktop catalog always has aliases and registrations.
    /// Return only the registration bit, never the adapter path or digest.
    pub fn desktop_workspaces(
        &self,
        capabilities: impl Fn() -> flint_protocol::BackendCapabilities,
    ) -> Result<Vec<Workspace>> {
        let mut query = self.db.prepare_cached(
            "SELECT w.id,w.name,w.root_path,w.alias,c.workspace_id IS NOT NULL
             FROM desktop_workspaces w LEFT JOIN desktop_cli c ON c.workspace_id=w.id
             ORDER BY w.id DESC",
        )?;
        Ok(query
            .query_map([], |row| {
                let mut project = workspace(row)?;
                project.cli = row.get::<_, bool>(4)?.then(&capabilities);
                Ok(project)
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn workspace(&self, id: u32) -> Result<Option<Workspace>> {
        Ok(self
            .db
            .query_row(
                &format!("{} WHERE id=?1", self.workspace_query()?),
                [id],
                workspace,
            )
            .optional()?)
    }

    pub fn add_workspace(&self, name: &str, root: &str) -> Result<Workspace> {
        Ok(self.db.query_row(
            "INSERT INTO desktop_workspaces(id,name,root_path)
             VALUES ((SELECT workspace+1 FROM desktop_sequence),?1,?2)
             ON CONFLICT(root_path) DO UPDATE SET name=excluded.name RETURNING id,name,root_path,alias",
            params![name, root],
            workspace,
        )?)
    }

    pub fn workspace_runtime_env(&self, id: u32) -> Result<WorkspaceRuntimeEnv> {
        // New and pre-migration workspaces both default to native until configured.
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT env.data FROM desktop_workspaces AS w
                 LEFT JOIN desktop_workspace_runtime_env AS env ON env.workspace_id=w.id
                 WHERE w.id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(HistoryError::Invalid("unknown workspace"))?;
        match data {
            Some(data) => serde_json::from_str(&data)
                .map_err(|_| HistoryError::Invalid("invalid workspace runtime environment")),
            None => Ok(WorkspaceRuntimeEnv::default()),
        }
    }

    pub fn set_workspace_runtime_env(&self, id: u32, env: &WorkspaceRuntimeEnv) -> Result<()> {
        let data = serde_json::to_string(env)
            .map_err(|_| HistoryError::Invalid("invalid runtime environment"))?;
        if self.db.execute(
            "INSERT INTO desktop_workspace_runtime_env(workspace_id,data)
             SELECT id,?2 FROM desktop_workspaces WHERE id=?1
             ON CONFLICT(workspace_id) DO UPDATE SET data=excluded.data",
            params![id, data],
        )? != 1
        {
            return Err(HistoryError::Invalid("unknown workspace"));
        }
        Ok(())
    }

    pub fn chat_mode(&self, id: u32) -> Result<Option<AgentMode>> {
        let value: Option<String> =
            self.db
                .query_row("SELECT mode FROM desktop_sessions WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
        decode_mode(value)
    }

    pub fn select_mode(&self, id: u32, mode: AgentMode) -> Result<()> {
        let value =
            serde_json::to_string(&mode).map_err(|_| HistoryError::Invalid("invalid mode"))?;
        if self.db.execute(
            "UPDATE desktop_sessions SET mode=?2 WHERE id=?1",
            params![id, value],
        )? != 1
        {
            return Err(HistoryError::Invalid("unknown session"));
        }
        Ok(())
    }

    pub fn chat_workspace(&self, chat: u32) -> Result<Option<u32>> {
        Ok(self.db.query_row(
            "SELECT workspace_id FROM desktop_sessions WHERE id=?1",
            [chat],
            |row| row.get(0),
        )?)
    }

    pub fn desktop_settings(&self) -> Result<DesktopSettings> {
        let mut query = self
            .db
            .prepare_cached("SELECT data FROM desktop_settings WHERE id=1")?;
        let mut rows = query.query([])?;
        let mut settings: DesktopSettings = if let Some(row) = rows.next()? {
            let data = row
                .get_ref(0)?
                .as_str()
                .map_err(|_| HistoryError::Invalid("invalid desktop settings"))?;
            serde_json::from_str(data)
                .map_err(|_| HistoryError::Invalid("invalid desktop settings"))?
        } else {
            DesktopSettings::default()
        };
        // Profiles can exist before the first settings save.
        let mut profiles = self
            .db
            .prepare_cached("SELECT profile FROM desktop_cli_engines ORDER BY rowid")?;
        let mut rows = profiles.query([])?;
        settings.cli_engines.clear();
        while let Some(row) = rows.next()? {
            let profile = row
                .get_ref(0)?
                .as_str()
                .map_err(|_| HistoryError::Invalid("invalid CLI profile"))?;
            settings.cli_engines.push(
                serde_json::from_str(profile)
                    .map_err(|_| HistoryError::Invalid("invalid CLI profile"))?,
            );
        }
        Ok(settings)
    }

    pub fn protected_key(&self, provider: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .query_row(
                "SELECT protected FROM desktop_secrets WHERE provider_id=?1",
                [provider],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Commit public metadata, encrypted key rotation and invalidated choices together.
    pub fn save_desktop_settings(
        &mut self,
        settings: &DesktopSettings,
        rotation: Option<(&str, &[u8])>,
    ) -> Result<()> {
        if !settings.budget.is_valid() {
            return Err(HistoryError::Invalid("invalid budget settings"));
        }
        if !settings.compression.is_valid() {
            return Err(HistoryError::Invalid("invalid compression threshold"));
        }
        let data = serde_json::to_string(settings)
            .map_err(|_| HistoryError::Invalid("invalid desktop settings"))?;
        // A turn may still be publishing its awaiting-approval state when the
        // route changes. A deferred transaction that reads the CLI catalog
        // first cannot wait for that WAL writer when upgrading to a write.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        use flint_protocol::ModelRole::*;
        for role in [Planner, Executor, Summarizer] {
            if let (model, Some(id)) = settings.routing.target(role)
                && (model.is_some() || !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM desktop_cli_engines WHERE id=?1 AND profile->>'enabled'=1)",
                    [id], |row| row.get::<_,bool>(0),
                )?)
            {
                return Err(HistoryError::Invalid("invalid CLI role target"));
            }
        }
        tx.execute(
            "INSERT INTO desktop_settings VALUES (1,json_remove(?1,'$.cli_engines'))
             ON CONFLICT(id) DO UPDATE SET data=excluded.data WHERE data<>excluded.data",
            [&data],
        )?;
        if let Some((id, protected)) = rotation {
            tx.execute("INSERT INTO desktop_secrets VALUES (?1,?2) ON CONFLICT(provider_id) DO UPDATE SET protected=excluded.protected",params![id,protected])?;
        }
        tx.execute(
            "DELETE FROM desktop_secrets WHERE provider_id NOT IN
            (SELECT value->>'id' FROM json_each(?1,'$.providers'))",
            [&data],
        )?;
        tx.execute(
            "DELETE FROM desktop_choices WHERE (provider_id,model_id) NOT IN
            (SELECT m.value->>'provider_id',m.value->>'model_id' FROM json_each(?1,'$.models') m
             JOIN json_each(?1,'$.providers') p ON p.value->>'id'=m.value->>'provider_id'
             WHERE m.value->>'enabled' AND p.value->>'enabled')",
            [&data],
        )?;
        if settings.routing.planner_cli.is_none()
            && !settings.routing.planner.as_ref().is_some_and(|choice| {
                settings
                    .providers
                    .iter()
                    .any(|p| p.enabled && p.id == choice.provider_id)
                    && settings.models.iter().any(|m| {
                        m.enabled
                            && m.provider_id == choice.provider_id
                            && m.model_id == choice.model_id
                    })
            })
        {
            tx.execute("UPDATE desktop_sessions SET planner=0 WHERE planner=1", [])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn select_chat_model(&self, id: u32, model: Option<&ModelRef>) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM desktop_cli_choices WHERE chat=?1", [id])?;
        if let Some(model) = model {
            let effort = model
                .reasoning_effort
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|_| HistoryError::Invalid("invalid reasoning effort"))?;
            tx.execute(
                "INSERT INTO desktop_choices(chat,provider_id,model_id,effort) VALUES (?1,?2,?3,?4)
                 ON CONFLICT(chat) DO UPDATE SET provider_id=excluded.provider_id,model_id=excluded.model_id,effort=excluded.effort",
                params![id,model.provider_id,model.model_id,effort],
            )?;
        } else {
            tx.execute("DELETE FROM desktop_choices WHERE chat=?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn chat_model(&self, id: u32) -> Result<Option<ModelRef>> {
        Ok(self
            .db
            .query_row(
                "SELECT provider_id,model_id,effort FROM desktop_choices WHERE chat=?1",
                [id],
                |row| {
                    Ok(ModelRef {
                        provider_id: row.get(0)?,
                        model_id: row.get(1)?,
                        reasoning_effort: effort(row, 2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Resolve an artifact through its owning desktop turn. No client-controlled Blob IDs.
    pub fn chat_artifact(
        &self,
        session: &str,
        turn: &str,
        call: &str,
    ) -> Result<Option<super::StoredText>> {
        let mut query = self.db.prepare_cached(
            "SELECT a.byte_len,a.inline_text,a.blob_hash,a.preview FROM artifacts a
             JOIN ask_requests r USING(session_id,turn_no)
             WHERE a.session_id=?1 AND r.stream_turn=?2 AND a.call_id=?3",
        )?;
        let mut rows = query.query(params![session, turn, call])?;
        rows.next()?
            .map(|row| super::decode_body(row, 0))
            .transpose()
    }

    pub fn interrupt_chat(&mut self, session: &str, now_ms: u64) -> Result<()> {
        let now =
            i64::try_from(now_ms).map_err(|_| HistoryError::Invalid("Ask interruption time"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::events::interrupt(
            &tx,
            now,
            Some(session),
            super::PermissionRevocation::Interrupted,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn create_chat(&self) -> Result<ChatSession> {
        self.create_chat_in(None)
    }

    pub fn create_chat_in(&self, workspace_id: Option<u32>) -> Result<ChatSession> {
        let id: u32 = self.db.query_row(
            "INSERT INTO desktop_sessions(id,workspace_id) VALUES ((SELECT chat+1 FROM desktop_sequence),?1) RETURNING id",
            [workspace_id],
            |r| r.get(0),
        )?;
        Ok(ChatSession {
            parent_session_id: None,
            forked_from_turn: None,
            pinned: Some(false),
            archived: Some(false),
            cli: None,
            cli_engine_id: None,
            planner: None,
            mode: None,
            workspace_id,
            session_id: format!("chat-{id}"),
            label: "新对话".into(),
            after: WireU64(0),
            model: None,
            tags: None,
        })
    }

    pub fn has_chat(&self, id: u32) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM desktop_sessions WHERE id=?1)")?
            .query_row([id], |r| r.get(0))?)
    }

    /// Read the cursor in the same statement as the head turn. Replay that
    /// turn from its first event, including partial output after a disconnect.
    pub fn chat_sessions(&self, before: Option<u32>) -> Result<(Vec<ChatSession>, Option<u32>)> {
        self.chat_sessions_in(before, false)
    }

    pub const CHAT_SESSIONS_SQL: &'static str = concat!(
        include_str!("chat_sessions.sql"),
        " WHERE archived=?1 AND (s.pinned,s.updated_at,s.id)<(?2,?3,?4)
          ORDER BY s.pinned DESC,s.updated_at DESC,s.id DESC LIMIT 51"
    );

    pub fn chat_sessions_in(
        &self,
        before: Option<u32>,
        archived: bool,
    ) -> Result<(Vec<ChatSession>, Option<u32>)> {
        // The public cursor stays an ID. Resolve its sort key and page against
        // the same WAL snapshot, even across the pinned/unpinned boundary.
        let _snapshot = before
            .map(|_| self.db.unchecked_transaction())
            .transpose()?;
        let (pin, updated, id) = match before {
            None => (2_i64, i64::MAX, i64::MAX),
            Some(id) => self
                .db
                .prepare_cached(
                    "SELECT pinned,updated_at,id FROM desktop_sessions WHERE id=?1 AND archived=?2",
                )?
                .query_row(params![id, archived], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?,
        };
        // A read-only catalog report can precede the desktop owner's migration.
        // Keep the indexed query unchanged on current stores.
        let mut query = match self.db.prepare_cached(Self::CHAT_SESSIONS_SQL) {
            Err(error) => {
                let mut legacy = Vec::new();
                if !self
                    .db
                    .column_exists(None, "desktop_sessions", "parent_session_id")?
                    || !self
                        .db
                        .column_exists(None, "desktop_sessions", "forked_from_turn")?
                {
                    legacy.push(
                        "desktop_sessions AS (
                           SELECT *, NULL AS parent_session_id, NULL AS forked_from_turn
                           FROM main.desktop_sessions
                         )",
                    );
                }
                if !self.db.table_exists(None, "session_tags")? {
                    legacy.push("session_tags(session_id,tag) AS (SELECT NULL,NULL WHERE 0)");
                }
                if legacy.is_empty() {
                    return Err(error.into());
                }
                self.db.prepare_cached(&format!(
                    "WITH {} {}",
                    legacy.join(", "),
                    Self::CHAT_SESSIONS_SQL
                ))?
            }
            Ok(query) => query,
        };
        let mut rows = query.query(params![archived, pin, updated, id])?;
        let mut sessions = Vec::new();
        let mut last = None;
        while let Some(row) = rows.next()? {
            if sessions.len() == 50 {
                return Ok((sessions, last));
            }
            if sessions.is_empty() {
                sessions.reserve_exact(50);
            }
            let id: u32 = row.get(0)?;
            last = Some(id);
            sessions.push(Self::chat_summary(row, archived)?);
        }
        Ok((sessions, None))
    }

    pub(super) fn chat_summary(row: &rusqlite::Row<'_>, archived: bool) -> Result<ChatSession> {
        let id: u32 = row.get(0)?;
        Ok(ChatSession {
            parent_session_id: row.get(12)?,
            forked_from_turn: row.get(13)?,
            tags: Some(super::search::decode_tags(&row.get::<_, String>(14)?)),
            pinned: Some(row.get(9)?),
            archived: Some(archived),
            cli_engine_id: row.get(11)?,
            cli: row.get::<_, bool>(8)?.then_some(true),
            planner: row.get::<_, bool>(10)?.then_some(true),
            mode: decode_mode(row.get(7)?)?,
            workspace_id: row.get(6)?,
            session_id: format!("chat-{id}"),
            label: row.get(1)?,
            model: match row.get(3)? {
                Some(provider_id) => Some(ModelRef {
                    provider_id,
                    model_id: row.get(4)?,
                    reasoning_effort: effort(row, 5)?,
                }),
                None => None,
            },
            after: WireU64(
                u64::try_from(row.get::<_, i64>(2)?)
                    .map_err(|_| super::HistoryError::Invalid("negative chat cursor"))?,
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_catalog_writes_wait_for_the_session_writer_before_reading() -> Result<()> {
        use std::cell::Cell;

        // Model a workflow event still being written when the desktop receives
        // a profile or routing change. Release its WAL writer lock on the first
        // busy callback. A deferred read-to-write upgrade skips this callback.
        thread_local! {
            static WRITER: Cell<Option<rusqlite::Connection>> = const { Cell::new(None) };
        }
        let tmp = tempfile::tempdir()?;
        let mut db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.db.busy_handler(Some(|_| WRITER.take().is_some()))?;
        let hold_writer = || -> Result<()> {
            let writer = History::open(tmp.path())?.db;
            writer.execute_batch("BEGIN IMMEDIATE")?;
            WRITER.set(Some(writer));
            Ok(())
        };
        let profile = CliEngineProfile {
            id: "worker".into(),
            name: "Worker".into(),
            kind: flint_protocol::CliEngineKind::Custom,
            program: "worker".into(),
            args: vec![],
            enabled: true,
            detected_version: None,
            verified_digest_short: None,
        };
        db.save_cli_engine(&profile, [1; 32])?;
        let mut settings = db.desktop_settings()?;
        settings.routing.executor_cli = Some(profile.id.clone());
        hold_writer()?;
        db.save_desktop_settings(&settings, None)?;
        assert!(WRITER.take().is_none());
        assert_eq!(
            db.desktop_settings()?.routing.executor_cli,
            Some(profile.id.clone())
        );

        hold_writer()?;
        db.save_cli_engine(&profile, [2; 32])?;
        assert!(WRITER.take().is_none());
        assert!(db.desktop_settings()?.routing.executor_cli.is_none());
        Ok(())
    }

    #[test]
    fn profiles_migrate_without_rebinding_legacy_chats() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.add_workspace("fixture", "fixture")?;
        db.create_chat_in(Some(1))?;
        db.register_cli_adapter(1, "review", [1; 32], CliAdapter::Review)?;
        db.select_cli(1)?;
        db.create_chat()?;
        db.db.execute_batch(
            "ALTER TABLE desktop_cli_choices DROP COLUMN profile_id;
            DROP TABLE desktop_cli_engines;",
        )?;
        db.init_desktop()?;
        db.init_desktop()?;
        assert!(db.chat_uses_cli(1)?);
        assert!(db.chat_cli_engine(1)?.is_none());
        let mut profile = CliEngineProfile {
            id: "reader".into(),
            name: "Reader".into(),
            kind: flint_protocol::CliEngineKind::Custom,
            program: "reader".into(),
            args: vec![],
            enabled: true,
            detected_version: None,
            verified_digest_short: None,
        };
        let model = ModelRef {
            provider_id: "p".into(),
            model_id: "one".into(),
            reasoning_effort: None,
        };
        db.select_chat_model(2, Some(&model))?;
        db.save_cli_engine(&profile, [2; 32])?;
        assert!(db.desktop_settings()?.cli_engines == std::slice::from_ref(&profile));
        db.select_chat_cli_engine(2, Some("reader"))?;
        let tags = ["review".to_owned()];
        db.set_session_tags("chat-2", &tags)?;
        let (sessions, _) = db.chat_sessions(None)?;
        assert_eq!(sessions.len(), 2);
        for session in sessions {
            assert_eq!(session.cli, Some(true));
            let is_reader = session.session_id == "chat-2";
            assert_eq!(
                session.cli_engine_id.as_deref(),
                is_reader.then_some("reader")
            );
            let expected = if is_reader { tags.as_slice() } else { &[] };
            assert_eq!(session.tags.as_deref(), Some(expected));
        }
        db.select_chat_cli_engine(2, None)?;
        assert!(!db.chat_uses_cli(2)?);
        assert!(db.chat_model(2)?.as_ref() == Some(&model));
        db.select_chat_cli_engine(2, Some("reader"))?;
        db.save_cli_engine(&profile, [2; 32])?;
        assert_eq!(db.chat_cli_engine(2)?.as_deref(), Some("reader"));
        profile.args.push("--plain".into());
        db.save_cli_engine(&profile, [2; 32])?;
        assert!(!db.chat_uses_cli(2)?);
        db.select_chat_cli_engine(2, Some("reader"))?;
        db.save_cli_engine(&profile, [3; 32])?;
        assert!(!db.chat_uses_cli(2)?);
        db.select_chat_cli_engine(2, Some("reader"))?;
        profile.enabled = false;
        db.save_cli_engine(&profile, [3; 32])?;
        assert!(!db.chat_uses_cli(2)?);
        assert!(db.select_chat_cli_engine(2, Some("reader")).is_err());
        db.save_desktop_settings(&DesktopSettings::default(), None)?;
        assert_eq!(db.desktop_settings()?.cli_engines.len(), 1);
        db.remove_cli_engine("reader")?;
        db.remove_cli_engine("reader")?;
        assert!(db.desktop_settings()?.cli_engines.is_empty());
        assert!(db.chat_uses_cli(1)?);
        Ok(())
    }

    #[test]
    fn legacy_and_mixed_routes_reopen_and_detach_atomically() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.create_chat()?;
        let mut old = serde_json::to_value(DesktopSettings::default()).expect("settings JSON");
        old.as_object_mut()
            .expect("settings object")
            .remove("cli_engines");
        old["routing"] = serde_json::json!({"executor":{"provider_id":"p","model_id":"legacy"}});
        db.db.execute(
            "INSERT INTO desktop_settings VALUES(1,?1)",
            [old.to_string()],
        )?;
        let mut settings = db.desktop_settings()?;
        assert!(settings.routing.executor_cli.is_none());
        assert!(settings.cli_engines.is_empty());
        settings.budget.daily_budget_usd_micros = Some(u64::MAX);
        settings.routing.planner_cli = Some("local".into());
        settings.routing.summarizer_cli = Some("local".into());
        assert!(db.save_desktop_settings(&settings, None).is_err());
        db.save_cli_engine(
            &CliEngineProfile {
                id: "local".into(),
                name: "Local".into(),
                kind: flint_protocol::CliEngineKind::Custom,
                program: "reader".into(),
                args: vec![],
                enabled: true,
                detected_version: None,
                verified_digest_short: None,
            },
            [1; 32],
        )?;
        db.select_chat_planner(1, true)?;
        db.save_desktop_settings(&settings, None)?;
        drop(db);
        let mut db = History::open(tmp.path())?;
        let reopened = db.desktop_settings()?;
        assert_eq!(reopened.budget, settings.budget);
        assert_eq!(reopened.cli_engines.len(), 1);
        // Reloading the separate CLI catalog must not turn a repeated save into a write.
        let changes = db.db.total_changes();
        db.save_desktop_settings(&reopened, None)?;
        assert_eq!(db.db.total_changes(), changes);
        let mixed = reopened.routing;
        assert_eq!(mixed.planner_cli.as_deref(), Some("local"));
        assert_eq!(mixed.summarizer_cli, mixed.planner_cli);
        assert_eq!(db.chat_sessions(None)?.0[0].planner, Some(true));
        db.remove_cli_engine("local")?;
        let detached = db.desktop_settings()?;
        assert_eq!(detached.budget, settings.budget);
        let cleaned = detached.routing;
        assert!(cleaned.planner_cli.is_none() && cleaned.summarizer_cli.is_none());
        assert_eq!(
            cleaned.executor.as_ref().map(|m| m.model_id.as_str()),
            Some("legacy")
        );
        assert_eq!(db.chat_sessions(None)?.0[0].planner, None);
        // Removing just the executor must also disarm orchestration and
        // clear direct choices. Reusing its identifier cannot rebind them.
        let mut settings = db.desktop_settings()?;
        let profile = CliEngineProfile {
            id: "worker".into(),
            name: "Worker".into(),
            kind: flint_protocol::CliEngineKind::Custom,
            program: "worker".into(),
            args: vec![],
            enabled: true,
            detected_version: None,
            verified_digest_short: None,
        };
        db.save_cli_engine(&profile, [2; 32])?;
        settings.routing.executor = None;
        settings.routing.executor_cli = Some(profile.id.clone());
        db.save_desktop_settings(&settings, None)?;
        db.select_chat_planner(1, true)?;
        db.create_chat()?;
        db.select_chat_cli_engine(2, Some(&profile.id))?;
        db.remove_cli_engine(&profile.id)?;
        db.save_cli_engine(&profile, [3; 32])?;
        assert!(!db.chat_uses_cli(2)?);
        assert!(!db.chat_uses_planner(1)?);
        assert!(db.desktop_settings()?.routing.executor_cli.is_none());
        Ok(())
    }

    #[test]
    fn legacy_settings_keep_automatic_compression_and_reopen_with_override() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.db.execute(
            "INSERT INTO desktop_settings VALUES(1,?1)",
            [r#"{"providers":[],"models":[],"routing":{},"left_width":250,"right_width":320}"#],
        )?;
        let mut settings = db.desktop_settings()?;
        assert_eq!(settings.budget, flint_protocol::BudgetConfig::default());
        settings.budget.daily_budget_usd_micros = Some(123);
        assert_eq!(
            settings.compression,
            flint_protocol::CompressionConfig::default()
        );
        settings.compression.auto_enabled = false;
        settings.compression.threshold_tokens = Some(100_000);
        db.save_desktop_settings(&settings, None)?;
        settings.compression.threshold_percent = Some(60);
        assert!(db.save_desktop_settings(&settings, None).is_err());
        drop(db);
        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        let saved = db.desktop_settings()?;
        assert_eq!(saved.budget, settings.budget);
        assert_eq!(saved.left_width, 250);
        assert!(!saved.compression.auto_enabled);
        assert_eq!(saved.compression.threshold_tokens, Some(100_000));
        assert_eq!(saved.compression.threshold_percent, None);
        Ok(())
    }

    #[test]
    fn planner_migrates_reopens_and_excludes_cli() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.add_workspace("fixture", "fixture")?;
        db.create_chat_in(Some(1))?;
        db.rename_session(1, "旧会话")?;
        db.db
            .execute_batch("ALTER TABLE desktop_sessions DROP COLUMN planner")?;
        db.init_desktop()?;
        assert_eq!(db.chat_sessions(None)?.0[0].planner, None);
        assert!(db.select_chat_planner(2, true).is_err());
        db.register_cli_adapter(1, "review", [1; 32], CliAdapter::Review)?;
        db.select_cli(1)?;
        db.select_chat_planner(1, false)?;
        assert!(db.chat_uses_cli(1)?);
        db.select_chat_planner(1, true)?;
        drop(db);

        let mut db = History::open(tmp.path())?;
        db.init_desktop()?;
        let sessions = db.chat_sessions(None)?.0;
        assert_eq!(sessions[0].label, "旧会话");
        assert_eq!(sessions[0].planner, Some(true));
        assert_eq!(sessions[0].cli, None);
        db.select_cli(1)?;
        assert_eq!(db.chat_sessions(None)?.0[0].planner, None);
        db.select_chat_planner(1, true)?;
        db.archive_session(1, true)?;
        let mut settings = DesktopSettings::default();
        settings.routing.planner = Some(ModelRef {
            provider_id: "removed".into(),
            model_id: "missing".into(),
            reasoning_effort: None,
        });
        db.save_desktop_settings(&settings, None)?;
        assert_eq!(db.chat_sessions_in(None, true)?.0[0].planner, None);
        Ok(())
    }

    #[test]
    fn codex_route_migration_and_reselection_fail_closed() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.add_workspace("fixture", "fixture")?;
        db.create_chat_in(Some(1))?;
        db.register_cli_adapter(1, "review", [1; 32], CliAdapter::Review)?;
        db.select_cli(1)?;
        db.db
            .execute_batch("ALTER TABLE desktop_cli DROP COLUMN codex_local")?;
        assert_eq!(
            History::read_only(tmp.path())?.cli_adapter(1)?,
            CliAdapter::Review
        );
        db.init_desktop()?;
        assert!(db.chat_uses_cli(1)?);
        let local = |port, model| CliAdapter::codex_local(port, model);
        for (port, model) in [
            (80, "test"),
            (8080, ""),
            (8080, "name\n--unsafe"),
            (8080, "model?key"),
        ] {
            assert!(local(port, model).is_err());
        }
        for (port, model) in [(8080, "a"), (8080, "b:1"), (8081, "b:1")] {
            db.register_cli_adapter(1, "codex", [2; 32], local(port, model)?)?;
            assert!(!db.chat_uses_cli(1)?);
            db.select_cli(1)?;
            db.register_cli_adapter(1, "codex", [2; 32], local(port, model)?)?;
            assert!(db.chat_uses_cli(1)?);
            let saved = History::read_only(tmp.path())?;
            assert_eq!(saved.cli_adapter(1)?, local(port, model)?);
            assert!(saved.cli_scratch_root().is_err());
        }
        db.db
            .execute_batch("UPDATE desktop_cli SET codex_local='invalid'")?;
        assert!(db.cli_adapter(1).is_err());
        db.register_cli_adapter(1, "review", [1; 32], CliAdapter::Review)?;
        assert!(!db.chat_uses_cli(1)?);
        Ok(())
    }

    #[test]
    fn workspace_runtime_environment_is_idempotent_and_survives_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        db.add_workspace("fixture", "fixture")?;
        assert_eq!(db.workspace_runtime_env(1)?, WorkspaceRuntimeEnv::Native);
        let env = WorkspaceRuntimeEnv::Docker {
            image: "ubuntu:24.04".into(),
            network_disabled: true,
            read_only_rootfs: true,
        };
        db.set_workspace_runtime_env(1, &env)?;
        db.set_workspace_runtime_env(1, &env)?;
        assert_eq!(db.workspace_runtime_env(1)?, env);
        drop(db);

        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        assert_eq!(db.workspace_runtime_env(1)?, env);
        Ok(())
    }

    #[test]
    fn workspace_runtime_environment_migrates_and_is_isolated() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = History::open(tmp.path())?;
        db.db.execute_batch(
            "CREATE TABLE desktop_workspaces (
                id INTEGER PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE) STRICT;
             INSERT INTO desktop_workspaces VALUES (1, 'fixture', 'fixture')",
        )?;
        db.init_desktop()?;
        assert_eq!(db.workspace_runtime_env(1)?, WorkspaceRuntimeEnv::Native);
        let env = WorkspaceRuntimeEnv::Wsl2 {
            distro: "Ubuntu".into(),
        };
        assert!(db.workspace_runtime_env(2).is_err());
        assert!(db.set_workspace_runtime_env(2, &env).is_err());
        db.add_workspace("other", "other")?;
        db.set_workspace_runtime_env(2, &env)?;
        db.add_workspace("other", "other")?;
        db.init_desktop()?;
        assert_eq!(db.workspace_runtime_env(2)?, env);
        assert_eq!(db.workspace_runtime_env(1)?, WorkspaceRuntimeEnv::Native);
        Ok(())
    }

    #[test]
    fn removing_workspace_clears_only_its_runtime_and_retires_the_id() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        let kept = db.add_workspace("kept", "kept")?.workspace_id;
        let removed = db.add_workspace("project", "project")?.workspace_id;
        let env = WorkspaceRuntimeEnv::Docker {
            image: "ubuntu:24.04".into(),
            network_disabled: false,
            read_only_rootfs: true,
        };
        db.set_workspace_runtime_env(kept, &env)?;
        db.set_workspace_runtime_env(removed, &env)?;
        db.remove_workspace(removed)?;
        // Check the child table directly: the workspace JOIN hides orphan rows.
        let remaining: Vec<u32> = db
            .db
            .prepare("SELECT workspace_id FROM desktop_workspace_runtime_env")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(remaining, [kept]);
        drop(db);

        let db = History::open(tmp.path())?;
        db.init_desktop()?;
        let replacement = db.add_workspace("project", "project")?.workspace_id;
        assert_ne!(replacement, removed);
        assert!(db.workspace_runtime_env(removed).is_err());
        assert!(db.set_workspace_runtime_env(removed, &env).is_err());
        assert_eq!(
            db.workspace_runtime_env(replacement)?,
            WorkspaceRuntimeEnv::Native
        );
        assert_eq!(db.workspace_runtime_env(kept)?, env);
        Ok(())
    }
}
