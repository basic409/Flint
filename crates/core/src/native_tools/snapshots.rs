//! Operator-only, single-file recovery. Never accept a target path from IPC.
use super::*;
use flint_protocol::SnapshotDiffPreview;
use flint_storage::BeforeImage;

struct Recovery {
    edit: edit::EditTarget,
    saved: BeforeImage,
    current: FileState,
}

impl Recovery {
    fn current_bytes(&self) -> Option<&[u8]> {
        self.current.exists.then_some(self.current.bytes.as_slice())
    }

    fn changed(&self) -> bool {
        self.current_bytes() != self.saved.content.as_deref()
    }
}

impl NativeTools {
    /// Project only valid file names without touching historical checkouts.
    pub fn snapshot_relative_path(root: &Path, target: &Path) -> Option<String> {
        if !root.is_absolute() {
            return None;
        }
        let relative = target.strip_prefix(root).ok()?;
        let path = Self::workspace_path(root, relative).ok()?;
        Some(path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/"))
    }

    fn recovery(&self, session: &str, turn: &str, id: &str) -> Result<Recovery, NativeToolError> {
        let saved = self.history.before_image(session, turn, id)?;
        let target = Path::new(&saved.path);
        if !target.is_absolute() {
            return Err(NativeToolError::TargetChanged);
        }
        // Lexical containment, reserved names, reparse points and ancestor
        // handles are exactly the same as for a new native file edit.
        let edit = self
            .edit_target(target)?
            .ok_or(NativeToolError::TargetChanged)?;
        let current = edit.capture(self)?;
        Ok(Recovery {
            edit,
            saved,
            current,
        })
    }

    pub fn preview_snapshot_diff(
        &self,
        session: &str,
        turn: &str,
        id: &str,
    ) -> Result<SnapshotDiffPreview, NativeToolError> {
        let _workspace = self.guard_workspace()?;
        let recovery = self.recovery(session, turn, id)?;
        let relative_path = Self::snapshot_relative_path(&self.workspace_root, &recovery.edit.path)
            .ok_or(NativeToolError::TargetChanged)?;
        Ok(SnapshotDiffPreview {
            snapshot_id: id.into(),
            unified_diff: flint_storage::snapshot_diff(
                &relative_path,
                recovery.current_bytes(),
                recovery.saved.content.as_deref(),
            ),
            relative_path,
            has_conflicts_or_drifted: recovery.changed(),
            current_exists: recovery.current.exists,
        })
    }

    pub fn restore_snapshot(
        &mut self,
        session: &str,
        turn: &str,
        id: &str,
        now_ms: u64,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<String>, NativeToolError> {
        let _workspace = self.guard_workspace()?;
        let recovery = self.recovery(session, turn, id)?;
        if !recovery.changed() {
            let _idle = self.history.restore_guard(session)?;
            return Ok(None);
        }
        let Recovery {
            edit,
            saved,
            current,
        } = recovery;
        if current.read_only {
            return Err(NativeToolError::InvalidInput("edit target is read-only"));
        }
        let check = || {
            if cancelled() {
                Err(NativeToolError::Cancelled)
            } else {
                Ok(())
            }
        };
        check()?;
        let mut locked = if saved.content.is_some() {
            edit.verify(self, &current)?
        } else {
            #[cfg(windows)]
            let mut file = crate::path_guard::open_for_delete(&edit.path)?;
            #[cfg(unix)]
            let mut file = edit.open_for_delete()?;
            #[cfg(not(any(windows, unix)))]
            let mut file = open_regular(File::options().read(true), &edit.path)?;
            verify_edit_handle(&mut file, &current)?;
            Some(file)
        };

        // A restore can alternate between the same two images indefinitely.
        // Give each backup a fresh ID, including the absence before a re-create.
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("backup nonce unavailable"))?;
        let backup_id = format!("rollback-{:032x}", u128::from_le_bytes(nonce));
        let backup = SnapshotRecord {
            snapshot_id: backup_id.clone(),
            session_id: session.into(),
            task_id: backup_id.clone(),
            turn_id: turn.into(),
            operation_fingerprint: *blake3::hash(&self.operation_identity(id.as_bytes(), &current))
                .as_bytes(),
            created_at_ms: now_ms,
            files: vec![self.snapshot_file(&edit.path, &current)?],
        };
        let batch = self.history.begin()?;
        batch.add_restore_backup(backup)?;
        batch.commit()?;

        check()?;
        let _idle = self.history.restore_guard(session)?;
        let persisted = self.history.before_image(session, turn, &backup_id)?;
        if Path::new(&persisted.path) != edit.path
            || persisted.read_only != current.read_only
            || persisted.content.as_deref() != current.exists.then_some(current.bytes.as_slice())
        {
            return Err(NativeToolError::TargetChanged);
        }
        drop(persisted);
        check()?;
        self.guard_workspace()?;
        if let Some(bytes) = saved.content {
            edit.publish(&check, &current, &bytes, locked)?;
        } else {
            let file = locked.as_mut().ok_or(NativeToolError::TargetChanged)?;
            verify_edit_handle(file, &current)?;
            #[cfg(unix)]
            edit.discard(file)?;
            #[cfg(not(unix))]
            undo::discard(&edit.path, file)?;
        }
        Ok(Some(backup_id))
    }
}
