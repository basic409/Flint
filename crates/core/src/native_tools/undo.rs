use super::*;
use flint_protocol::WorktreeFileCheck;
use flint_storage::{BeforeImage, PendingChange, RedoImage, UndoFile};

pub(super) fn stamp(identity: [u8; 32], readonly: bool, bytes: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&identity);
    hash.update(&[u8::from(readonly)]);
    hash.update(bytes);
    *hash.finalize().as_bytes()
}

impl FileState {
    fn stamp(&self) -> Option<[u8; 32]> {
        self.identity
            .map(|id| stamp(id, self.read_only, &self.bytes))
    }
}

struct Restore {
    target: PathBuf,
    original: BeforeImage,
    _parents: Vec<File>,
    handle: Option<File>,
}

impl NativeTools {
    /// Bind a desktop Git review to ordinary files, including untracked rule copies.
    /// Discard additionally stores the exact dirty bytes in the private snapshot store.
    pub fn worktree_stamp(
        &mut self,
        paths: &[String],
        save: Option<&PermissionRequestRecord>,
        cancelled: &dyn Fn() -> bool,
        deadline: Instant,
    ) -> Result<[u8; 32], NativeToolError> {
        let _root = self.guard_workspace()?;
        if paths.len() > 36 {
            return Err(NativeToolError::InvalidInput("too many checkout changes"));
        }
        let mut hash = blake3::Hasher::new();
        let mut budget = 64 * 1024 * 1024_usize;
        let mut files = Vec::new();
        for path in paths {
            if cancelled() || Instant::now() >= deadline {
                return Err(NativeToolError::Cancelled);
            }
            let relative = Path::new(path);
            if path.is_empty()
                || !relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(NativeToolError::TargetChanged);
            }
            let target = self.workspace_root.join(relative);
            if self.resolve_target(&target, true)? != target {
                return Err(NativeToolError::TargetChanged);
            }
            let _guards = lock_parent(&target)?;
            let state = self.capture_file(&target)?;
            budget = budget
                .checked_sub(state.bytes.len())
                .ok_or(NativeToolError::InvalidInput(
                    "checkout changes exceed snapshot budget",
                ))?;
            hash.update(&[u8::from(state.exists)]);
            if let Some(stamp) = state.stamp() {
                hash.update(&stamp);
            }
            if save.is_some() {
                files.push(SnapshotFile {
                    path: target.display().to_string(),
                    existed: state.exists,
                    read_only: state.read_only,
                    content: self.history.blobs().put_reader(Cursor::new(&state.bytes))?,
                });
            }
        }
        if let Some(request) = save
            && !files.is_empty()
        {
            if request.state != PermissionRequestState::Consumed
                || request.operation != "git_discard"
            {
                return Err(NativeToolError::TargetChanged);
            }
            let snapshot = SnapshotRecord {
                snapshot_id: request.request_id.to_owned(),
                session_id: request.session_id.to_owned(),
                task_id: request.task_id.to_owned(),
                turn_id: request.turn_id.to_owned(),
                operation_fingerprint: request.operation_fingerprint,
                created_at_ms: request
                    .consumed_at_ms
                    .ok_or(NativeToolError::TargetChanged)?,
                files,
            };
            let tx = self.history.begin()?;
            tx.add_snapshot(&snapshot)?;
            tx.commit()?;
        }
        Ok(*hash.finalize().as_bytes())
    }

    pub(super) fn prepare_change(
        &self,
        id: Option<&str>,
        target: &Path,
        baseline: &FileState,
        after: Option<&[u8]>,
    ) -> Result<Option<PendingChange>, NativeToolError> {
        let path = target
            .strip_prefix(&self.workspace_root)
            .ok()
            .and_then(Path::to_str)
            .ok_or(NativeToolError::TargetChanged)?;
        Ok(self.history.prepare_change(
            id.ok_or(NativeToolError::TargetChanged)?,
            path,
            baseline.stamp(),
            after,
        )?)
    }

    fn matches_postimage(&self, change: &UndoFile) -> Result<bool, NativeToolError> {
        let target = self.workspace_root.join(&change.path);
        if !target.starts_with(&self.workspace_root)
            || self.resolve_target(&target, true)? != target
        {
            return Ok(false);
        }
        let _parent = lock_parent(&target)?;
        Ok(self.capture_file(&target)?.stamp() == change.expected)
    }

    /// Compare only the journaled paths of a settled turn. A partial undo
    /// has no single set of postimages that can be reviewed as current.
    pub fn check_worktree_files(
        &self,
        session: &str,
        turn: &str,
        cancelled: impl Fn() -> bool,
        deadline: Instant,
    ) -> Result<(u32, Vec<WorktreeFileCheck>), NativeToolError> {
        let _root = self.guard_workspace()?;
        let (number, undo, files) = self.history.undo_files(session, turn)?;
        if undo.is_some() {
            return Err(NativeToolError::InvalidInput("turn undo already started"));
        }
        let mut checks = Vec::with_capacity(files.len());
        for file in files {
            if cancelled() {
                return Err(NativeToolError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(NativeToolError::TimedOut);
            }
            checks.push(WorktreeFileCheck {
                matches: self.matches_postimage(&file)?,
                path: file.path,
            });
        }
        Ok((number, checks))
    }

    /// Re-open all changed files at completion, including targets expected to be absent.
    pub fn verify_turn(
        &self,
        session: &str,
        number: u32,
        stop: &NativeToolCancellationToken,
        deadline: Instant,
    ) -> Result<bool, NativeToolError> {
        let _root = self.guard_workspace()?;
        for change in self.history.turn_images(session, number)? {
            if stop.is_cancelled() {
                return Err(NativeToolError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(NativeToolError::TimedOut);
            }
            if !self.matches_postimage(&change)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Explicit operator command only. Never exposed in model tool definitions.
    /// Hold all existing targets and parents until the entire preflight succeeds.
    pub fn undo_turn(&self, session: &str, turn: &str) -> Result<(), NativeToolError> {
        let _workspace = self.guard_workspace()?;
        let (number, state, files) = self.history.undo_files(session, turn)?;
        if state == Some(true) {
            return Ok(());
        }
        let mut restores = Vec::new();
        let mut redo_images = Vec::new();
        let mut touched_paths = Vec::with_capacity(files.len());
        let mut remaining = 64 * 1024 * 1024_usize;
        for file in files {
            let relative = Path::new(&file.path);
            if relative.as_os_str().is_empty()
                || !relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(NativeToolError::TargetChanged);
            }
            let target = self.workspace_root.join(relative);
            let parents = lock_parent(&target)?;
            if self.resolve_target(relative, true)? != target {
                return Err(NativeToolError::TargetChanged);
            }
            let original = self.history.before_image(session, turn, &file.original)?;
            if Path::new(&original.path) != target {
                return Err(NativeToolError::TargetChanged);
            }
            remaining = remaining
                .checked_sub(original.content.as_ref().map_or(0, Vec::len))
                .ok_or(NativeToolError::InvalidInput("undo exceeds memory budget"))?;
            let baseline = self.capture_file(&target)?;
            touched_paths.push((file.path.clone(), target.clone()));
            // A durable pending marker permits resuming only exact, already-restored images.
            if state == Some(false)
                && baseline.exists == original.content.is_some()
                && baseline.read_only == original.read_only
                && baseline.bytes == original.content.as_deref().unwrap_or_default()
            {
                continue;
            }
            if baseline.stamp() != file.expected {
                return Err(NativeToolError::TargetChanged);
            }
            let handle = if baseline.exists {
                let mut handle = if original.content.is_some() {
                    open_regular(File::options().read(true).write(true), &target)?
                } else {
                    #[cfg(windows)]
                    let handle = crate::path_guard::open_for_delete(&target)?;
                    #[cfg(not(windows))]
                    let handle = open_regular(File::options().read(true), &target)?;
                    handle
                };
                verify_edit_handle(&mut handle, &baseline)?;
                Some(handle)
            } else {
                None
            };
            if state.is_none() {
                redo_images.push(RedoImage {
                    path: file.path,
                    existed: baseline.exists,
                    read_only: baseline.read_only,
                    bytes: baseline.bytes,
                });
            }
            restores.push(Restore {
                target,
                original,
                _parents: parents,
                handle,
            });
        }
        if state.is_none() {
            self.history
                .save_redo_images(session, number, &redo_images)?;
            self.history.record_undo(session, number, false)?;
        }
        for restore in restores {
            restore.apply()?;
        }
        let mut restored_stamps = Vec::with_capacity(touched_paths.len());
        for (rel, target) in touched_paths {
            let _parent = lock_parent(&target)?;
            restored_stamps.push((rel, self.capture_file(&target)?.stamp()));
        }
        self.history
            .complete_undo(session, number, &restored_stamps)?;
        Ok(())
    }

    /// Re-apply a previously undone turn, verifying every target still matches
    /// its post-undo disk stamp so external edits are never overwritten.
    pub fn redo_turn(&self, session: &str, turn: &str) -> Result<(), NativeToolError> {
        let _workspace = self.guard_workspace()?;
        let (number, files) = self.history.redo_files(session, turn)?;
        let mut restores = Vec::with_capacity(files.len());
        let mut touched_paths = Vec::with_capacity(files.len());
        let mut remaining = 64 * 1024 * 1024_usize;
        for file in files {
            let relative = Path::new(&file.path);
            if relative.as_os_str().is_empty()
                || !relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(NativeToolError::TargetChanged);
            }
            let target = self.workspace_root.join(relative);
            let parents = lock_parent(&target)?;
            if self.resolve_target(relative, true)? != target {
                return Err(NativeToolError::TargetChanged);
            }
            remaining = remaining
                .checked_sub(file.content.as_ref().map_or(0, Vec::len))
                .ok_or(NativeToolError::InvalidInput("redo exceeds memory budget"))?;
            let baseline = self.capture_file(&target)?;
            if baseline.stamp() != file.restored_stamp {
                return Err(NativeToolError::TargetChanged);
            }
            let handle = if baseline.exists {
                let mut handle = if file.content.is_some() {
                    open_regular(File::options().read(true).write(true), &target)?
                } else {
                    #[cfg(windows)]
                    let handle = crate::path_guard::open_for_delete(&target)?;
                    #[cfg(not(windows))]
                    let handle = open_regular(File::options().read(true), &target)?;
                    handle
                };
                verify_edit_handle(&mut handle, &baseline)?;
                Some(handle)
            } else {
                None
            };
            touched_paths.push((file.path, target.clone()));
            restores.push(Restore {
                target: target.clone(),
                original: BeforeImage {
                    path: target.display().to_string(),
                    content: file.content,
                    read_only: file.read_only,
                },
                _parents: parents,
                handle,
            });
        }
        for restore in restores {
            restore.apply()?;
        }
        let mut new_stamps = Vec::with_capacity(touched_paths.len());
        for (rel, target) in touched_paths {
            let _parent = lock_parent(&target)?;
            new_stamps.push((rel, self.capture_file(&target)?.stamp()));
        }
        self.history.finish_redo(session, number, &new_stamps)?;
        Ok(())
    }
}

impl Restore {
    fn apply(self) -> Result<(), NativeToolError> {
        let Some(bytes) = self.original.content else {
            if let Some(handle) = self.handle {
                discard(&self.target, &handle)?;
            }
            return Ok(());
        };
        let mut handle = match self.handle {
            Some(file) => file,
            None => open_regular(File::options().write(true).create_new(true), &self.target)?,
        };
        require_single_link(&handle)?;
        if !same_file_path(&self.target, &handle)? {
            return Err(NativeToolError::TargetChanged);
        }
        handle.rewind()?;
        handle.write_all(&bytes)?;
        handle.set_len(bytes.len() as u64)?;
        if self.original.read_only {
            let mut permissions = handle.metadata()?.permissions();
            permissions.set_readonly(true);
            handle.set_permissions(permissions)?;
        }
        handle.sync_all()?;
        Ok(())
    }
}

pub(super) fn discard(_target: &Path, handle: &File) -> Result<(), NativeToolError> {
    require_single_link(handle)?;
    #[cfg(windows)]
    arcforge_platform_fs::discard_open_file(handle)?;
    #[cfg(not(windows))]
    {
        if !same_file_path(_target, handle)? {
            return Err(NativeToolError::TargetChanged);
        }
        fs::remove_file(_target)?;
    }
    Ok(())
}
