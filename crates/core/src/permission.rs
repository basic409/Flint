use flint_protocol::AgentMode;
use std::{
    fs,
    hash::{Hash, Hasher},
    io,
    path::{Component, Path, PathBuf},
};

const MAX_TARGETS: usize = 1024;
const MAX_IDENTITY_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationClass {
    ReadOnly,
    Write,
    Delete,
    HighRisk,
    /// A policy-checked local program can be approved once even in Ask.
    WorkspaceCommand,
    Unknown,
}

pub struct PermissionOperation {
    pub class: OperationClass,
    pub targets: Vec<PathBuf>,
    pub may_modify_workspace: bool,
    identity_material: Vec<u8>,
}

impl PermissionOperation {
    /// Identity material must cover the immutable parameters used for this exact operation.
    pub fn new(
        class: OperationClass,
        targets: Vec<PathBuf>,
        may_modify_workspace: bool,
        identity_material: Vec<u8>,
    ) -> Self {
        Self {
            class,
            targets,
            may_modify_workspace,
            identity_material,
        }
    }
}

pub struct PermissionContext<'a> {
    pub mode: AgentMode,
    pub workspace_root: &'a Path,
    pub plan_approved: bool,
    pub approved_plan_scope: &'a [PathBuf],
    pub can_intercept_effects: bool,
    /// Filled only after the daemon consumes a one-shot approval reply for this fingerprint.
    pub approved_operation_fingerprint: Option<[u8; 32]>,
    /// Filled only after a durable pre-operation snapshot is recorded for this fingerprint.
    pub snapshot_fingerprint: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionAction {
    Allow,
    RequireSnapshot,
    RequireApproval,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionReason {
    Authorized,
    WriteDeniedInAsk,
    OutsideWorkspace,
    PlanApprovalRequired,
    OutsideApprovedPlan,
    DestructiveOperation,
    HighRiskOperation,
    SnapshotRequired,
    UnknownImpact,
    UnsupportedAutomaticControl,
    TargetResolutionFailed,
    InvalidWorkspace,
    InvalidPlanScope,
    OperationTooLarge,
    ApprovalRejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecision {
    pub action: PermissionAction,
    pub reason: PermissionReason,
    pub snapshot_required: bool,
    pub operation_fingerprint: Option<[u8; 32]>,
    pub resolved_targets: Vec<PathBuf>,
}

/// Evaluate one immutable operation at the execution boundary.
/// Callers re-evaluate immediately before side effects and consume approval tickets once.
pub fn evaluate_permission(
    context: &PermissionContext<'_>,
    operation: &PermissionOperation,
) -> PermissionDecision {
    if operation.targets.len() > MAX_TARGETS
        || operation.identity_material.len() > MAX_IDENTITY_BYTES
    {
        return denied(PermissionReason::OperationTooLarge, Vec::new(), None, false);
    }
    if operation.class == OperationClass::Unknown {
        return denied(PermissionReason::UnknownImpact, Vec::new(), None, false);
    }
    if matches!(
        operation.class,
        OperationClass::Write | OperationClass::Delete
    ) && operation.targets.is_empty()
    {
        return denied(PermissionReason::UnknownImpact, Vec::new(), None, false);
    }
    if operation.may_modify_workspace && operation.targets.is_empty() {
        return denied(PermissionReason::UnknownImpact, Vec::new(), None, false);
    }

    let workspace = match fs::canonicalize(context.workspace_root) {
        Ok(path) if path.is_dir() => path,
        _ => return denied(PermissionReason::InvalidWorkspace, Vec::new(), None, false),
    };
    let mut targets = Vec::with_capacity(operation.targets.len());
    for target in &operation.targets {
        match canonicalize_target(&workspace, target) {
            Ok(path) => targets.push(path),
            Err(_) => {
                return denied(
                    PermissionReason::TargetResolutionFailed,
                    targets,
                    None,
                    false,
                );
            }
        }
    }
    let fingerprint = match operation_fingerprint(operation, &targets) {
        Ok(fingerprint) => fingerprint,
        Err(_) => {
            return denied(
                PermissionReason::TargetResolutionFailed,
                targets,
                None,
                false,
            );
        }
    };
    let in_workspace = targets
        .iter()
        .map(|target| is_within(&workspace, target))
        .collect::<Vec<_>>();
    let has_outside_target = in_workspace.iter().any(|inside| !inside);
    let changes_workspace = matches!(
        operation.class,
        OperationClass::Write | OperationClass::Delete
    ) || (matches!(
        operation.class,
        OperationClass::HighRisk | OperationClass::WorkspaceCommand
    ) && operation.may_modify_workspace);
    let snapshot_required = changes_workspace && in_workspace.iter().any(|inside| *inside);
    let approval_matches = context.approved_operation_fingerprint == Some(fingerprint);
    let snapshot_matches = context.snapshot_fingerprint == Some(fingerprint);

    if has_outside_target && operation.may_modify_workspace {
        return denied(
            PermissionReason::OutsideWorkspace,
            targets,
            Some(fingerprint),
            false,
        );
    }

    if context.mode == AgentMode::Plan
        && !context.plan_approved
        && operation.class != OperationClass::ReadOnly
    {
        return require_approval(
            PermissionReason::PlanApprovalRequired,
            targets,
            fingerprint,
            snapshot_required,
        );
    }

    if matches!(context.mode, AgentMode::SandboxAuto | AgentMode::FullAuto)
        && !context.can_intercept_effects
        && matches!(
            operation.class,
            OperationClass::Write
                | OperationClass::Delete
                | OperationClass::HighRisk
                | OperationClass::WorkspaceCommand
        )
    {
        return denied(
            PermissionReason::UnsupportedAutomaticControl,
            targets,
            Some(fingerprint),
            snapshot_required,
        );
    }

    match operation.class {
        OperationClass::ReadOnly => {
            if has_outside_target && !approval_matches {
                return require_approval(
                    PermissionReason::OutsideWorkspace,
                    targets,
                    fingerprint,
                    false,
                );
            }
        }
        OperationClass::Write => {
            if context.mode == AgentMode::Ask {
                return denied(
                    PermissionReason::WriteDeniedInAsk,
                    targets,
                    Some(fingerprint),
                    snapshot_required,
                );
            }
            let outside_plan = if context.mode == AgentMode::Plan && context.plan_approved {
                match plan_contains_targets(&workspace, &targets, context.approved_plan_scope) {
                    Ok(in_scope) => !in_scope,
                    Err(()) => {
                        return denied(
                            PermissionReason::InvalidPlanScope,
                            targets,
                            Some(fingerprint),
                            snapshot_required,
                        );
                    }
                }
            } else {
                false
            };
            let approval_reason = if has_outside_target {
                Some(PermissionReason::OutsideWorkspace)
            } else if outside_plan {
                Some(PermissionReason::OutsideApprovedPlan)
            } else {
                None
            };
            if let Some(reason) = approval_reason
                && !approval_matches
            {
                return require_approval(reason, targets, fingerprint, snapshot_required);
            }
            if snapshot_required && !snapshot_matches {
                return require_snapshot(targets, fingerprint);
            }
        }
        OperationClass::Delete => {
            if context.mode == AgentMode::Ask {
                return denied(
                    PermissionReason::DestructiveOperation,
                    targets,
                    Some(fingerprint),
                    snapshot_required,
                );
            }
            if context.mode != AgentMode::FullAuto && !approval_matches {
                return require_approval(
                    PermissionReason::DestructiveOperation,
                    targets,
                    fingerprint,
                    snapshot_required,
                );
            }
            if snapshot_required && !snapshot_matches {
                return require_snapshot(targets, fingerprint);
            }
        }
        OperationClass::HighRisk | OperationClass::WorkspaceCommand => {
            if context.mode == AgentMode::Ask && operation.class == OperationClass::HighRisk {
                return denied(
                    PermissionReason::HighRiskOperation,
                    targets,
                    Some(fingerprint),
                    snapshot_required,
                );
            }
            if context.mode != AgentMode::FullAuto && !approval_matches {
                return require_approval(
                    PermissionReason::HighRiskOperation,
                    targets,
                    fingerprint,
                    snapshot_required,
                );
            }
            if snapshot_required && !snapshot_matches {
                return require_snapshot(targets, fingerprint);
            }
        }
        OperationClass::Unknown => {
            return denied(
                PermissionReason::UnknownImpact,
                targets,
                Some(fingerprint),
                snapshot_required,
            );
        }
    }

    PermissionDecision {
        action: PermissionAction::Allow,
        reason: PermissionReason::Authorized,
        snapshot_required,
        operation_fingerprint: Some(fingerprint),
        resolved_targets: targets,
    }
}

fn plan_contains_targets(
    workspace: &Path,
    targets: &[PathBuf],
    approved_scope: &[PathBuf],
) -> Result<bool, ()> {
    if approved_scope.is_empty() {
        return Ok(false);
    }
    let mut scopes = Vec::with_capacity(approved_scope.len());
    for scope in approved_scope {
        let resolved = canonicalize_target(workspace, scope).map_err(|_| ())?;
        if !is_within(workspace, &resolved) {
            return Err(());
        }
        scopes.push(resolved);
    }
    Ok(targets
        .iter()
        .all(|target| scopes.iter().any(|scope| is_within(scope, target))))
}

fn canonicalize_target(workspace: &Path, target: &Path) -> io::Result<PathBuf> {
    if target
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "parent traversal is not an authorized target",
        ));
    }
    let candidate = if target.is_absolute() {
        target.to_owned()
    } else {
        workspace.join(target)
    };
    let mut current = candidate.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(current) {
            Ok(existing) => {
                if !missing.is_empty() && !existing.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "target parent is not a directory",
                    ));
                }
                let mut resolved = existing;
                for component in missing.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Ok(metadata) = fs::symlink_metadata(current)
                    && metadata.file_type().is_symlink()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unresolvable symbolic link",
                    ));
                }
                let name = current.file_name().ok_or(error)?;
                missing.push(name.to_owned());
                current = current.parent().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "no existing target ancestor")
                })?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_within(root: &Path, target: &Path) -> bool {
    target.starts_with(root)
}

fn operation_fingerprint(
    operation: &PermissionOperation,
    targets: &[PathBuf],
) -> io::Result<[u8; 32]> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"flint-permission-operation-v1\0");
    let class = match operation.class {
        OperationClass::ReadOnly => b"read".as_slice(),
        OperationClass::Write => b"write".as_slice(),
        OperationClass::Delete => b"delete".as_slice(),
        OperationClass::HighRisk => b"high-risk".as_slice(),
        OperationClass::WorkspaceCommand => b"workspace-command".as_slice(),
        OperationClass::Unknown => b"unknown".as_slice(),
    };
    hash_field(&mut hash, class);
    hash.update(&[u8::from(operation.may_modify_workspace)]);
    hash.update(&(targets.len() as u64).to_le_bytes());
    for target in targets {
        hash_field(&mut hash, target.to_string_lossy().as_bytes());
        hash_target_state(&mut hash, target)?;
    }
    hash_field(&mut hash, &operation.identity_material);
    Ok(*hash.finalize().as_bytes())
}

fn hash_target_state(hash: &mut blake3::Hasher, target: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let Some(metadata) = metadata else {
        hash.update(&[0]);
        return Ok(());
    };

    hash.update(&[1]);
    hash.update(&metadata.len().to_le_bytes());
    hash.update(&[
        u8::from(metadata.is_file()),
        u8::from(metadata.is_dir()),
        u8::from(metadata.file_type().is_symlink()),
    ]);
    hash_metadata_time(hash, metadata.created());
    hash_metadata_time(hash, metadata.modified());
    hash_file_path_identity(hash, target)?;
    Ok(())
}

fn hash_metadata_time(hash: &mut blake3::Hasher, time: io::Result<std::time::SystemTime>) {
    if let Ok(time) = time
        && let Ok(duration) = time.duration_since(std::time::UNIX_EPOCH)
    {
        hash.update(&[1]);
        hash.update(&duration.as_secs().to_le_bytes());
        hash.update(&duration.subsec_nanos().to_le_bytes());
    } else {
        hash.update(&[0; 13]);
    }
}

struct Blake3Hasher<'a>(&'a mut blake3::Hasher);

impl Hasher for Blake3Hasher<'_> {
    fn finish(&self) -> u64 {
        0
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
}

fn hash_file_path_identity(hash: &mut blake3::Hasher, target: &Path) -> io::Result<()> {
    let handle = same_file::Handle::from_path(target)?;
    handle.hash(&mut Blake3Hasher(hash));
    Ok(())
}

pub(crate) fn file_identity(file: &fs::File) -> io::Result<[u8; 32]> {
    let handle = same_file::Handle::from_file(file.try_clone()?)?;
    let mut hash = blake3::Hasher::new();
    handle.hash(&mut Blake3Hasher(&mut hash));
    Ok(*hash.finalize().as_bytes())
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn existing_target_identity_is_part_of_the_approval_fingerprint()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace)?;
        let target = workspace.join("victim.txt");
        fs::write(&target, "old")?;
        let empty = [];
        let delete = PermissionOperation::new(
            OperationClass::Delete,
            vec![target.clone()],
            true,
            b"delete-one-file".to_vec(),
        );
        let request = evaluate_permission(
            &PermissionContext {
                mode: AgentMode::SandboxAuto,
                workspace_root: &workspace,
                plan_approved: false,
                approved_plan_scope: &empty,
                can_intercept_effects: true,
                approved_operation_fingerprint: None,
                snapshot_fingerprint: None,
            },
            &delete,
        );
        assert_eq!(request.action, PermissionAction::RequireApproval);

        fs::write(&target, "replacement with a different identity")?;
        let stale = evaluate_permission(
            &PermissionContext {
                mode: AgentMode::SandboxAuto,
                workspace_root: &workspace,
                plan_approved: false,
                approved_plan_scope: &empty,
                can_intercept_effects: true,
                approved_operation_fingerprint: request.operation_fingerprint,
                snapshot_fingerprint: None,
            },
            &delete,
        );
        assert_eq!(stale.action, PermissionAction::RequireApproval);
        Ok(())
    }
}

fn hash_field(hash: &mut blake3::Hasher, value: &[u8]) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value);
}

fn require_approval(
    reason: PermissionReason,
    targets: Vec<PathBuf>,
    fingerprint: [u8; 32],
    snapshot_required: bool,
) -> PermissionDecision {
    PermissionDecision {
        action: PermissionAction::RequireApproval,
        reason,
        snapshot_required,
        operation_fingerprint: Some(fingerprint),
        resolved_targets: targets,
    }
}

fn require_snapshot(targets: Vec<PathBuf>, fingerprint: [u8; 32]) -> PermissionDecision {
    PermissionDecision {
        action: PermissionAction::RequireSnapshot,
        reason: PermissionReason::SnapshotRequired,
        snapshot_required: true,
        operation_fingerprint: Some(fingerprint),
        resolved_targets: targets,
    }
}

fn denied(
    reason: PermissionReason,
    targets: Vec<PathBuf>,
    fingerprint: Option<[u8; 32]>,
    snapshot_required: bool,
) -> PermissionDecision {
    PermissionDecision {
        action: PermissionAction::Deny,
        reason,
        snapshot_required,
        operation_fingerprint: fingerprint,
        resolved_targets: targets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context<'a>(
        mode: AgentMode,
        workspace_root: &'a Path,
        plan_approved: bool,
        approved_plan_scope: &'a [PathBuf],
        can_intercept_effects: bool,
        approved_operation_fingerprint: Option<[u8; 32]>,
        snapshot_fingerprint: Option<[u8; 32]>,
    ) -> PermissionContext<'a> {
        PermissionContext {
            mode,
            workspace_root,
            plan_approved,
            approved_plan_scope,
            can_intercept_effects,
            approved_operation_fingerprint,
            snapshot_fingerprint,
        }
    }

    fn operation(class: OperationClass, target: impl Into<PathBuf>) -> PermissionOperation {
        let may_modify_workspace = matches!(
            class,
            OperationClass::Write | OperationClass::Delete | OperationClass::HighRisk
        );
        PermissionOperation::new(
            class,
            vec![target.into()],
            may_modify_workspace,
            b"immutable-fixture".to_vec(),
        )
    }

    #[test]
    fn ask_denies_writes_and_unknown_impact_defaults_to_deny()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspace");
        fs::create_dir(&path)?;
        let empty = [];
        let write = operation(OperationClass::Write, "src/new.rs");
        let decision = evaluate_permission(
            &context(AgentMode::Ask, &path, false, &empty, true, None, None),
            &write,
        );
        assert_eq!(decision.action, PermissionAction::Deny);

        let unknown = operation(OperationClass::Unknown, "src/new.rs");
        let decision = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &unknown,
        );
        assert_eq!(decision.action, PermissionAction::Deny);
        assert_eq!(decision.reason, PermissionReason::UnknownImpact);
        Ok(())
    }

    #[test]
    fn sandbox_auto_delete_requires_approval_then_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspace");
        fs::create_dir(&path)?;
        let target = path.join("file.txt");
        fs::write(&target, "original")?;
        let empty = [];
        let delete = operation(OperationClass::Delete, &target);
        let request = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &delete,
        );
        assert_eq!(request.action, PermissionAction::RequireApproval);
        assert!(request.snapshot_required);
        let fingerprint = request.operation_fingerprint;

        let snapshot = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                fingerprint,
                None,
            ),
            &delete,
        );
        assert_eq!(snapshot.action, PermissionAction::RequireSnapshot);
        let allowed = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                fingerprint,
                snapshot.operation_fingerprint,
            ),
            &delete,
        );
        assert_eq!(allowed.action, PermissionAction::Allow);
        Ok(())
    }

    #[test]
    fn outside_reads_require_exact_approval_and_writes_are_denied()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspace");
        let sibling = temp.path().join("workspace-sibling");
        fs::create_dir(&path)?;
        fs::create_dir(&sibling)?;
        let target = sibling.join("new.txt");
        let empty = [];
        let write = operation(OperationClass::Write, &target);
        let request = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &write,
        );
        assert_eq!(request.action, PermissionAction::Deny);
        assert_eq!(request.reason, PermissionReason::OutsideWorkspace);
        assert!(!request.snapshot_required);
        let plan_write = evaluate_permission(
            &context(AgentMode::Plan, &path, false, &empty, true, None, None),
            &write,
        );
        assert_eq!(plan_write.action, PermissionAction::Deny);
        assert_eq!(plan_write.reason, PermissionReason::OutsideWorkspace);
        let delete = operation(OperationClass::Delete, &target);
        let outside_delete = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &delete,
        );
        assert_eq!(outside_delete.action, PermissionAction::Deny);
        assert_eq!(outside_delete.reason, PermissionReason::OutsideWorkspace);

        let read = operation(OperationClass::ReadOnly, &target);
        let request = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &read,
        );
        assert_eq!(request.action, PermissionAction::RequireApproval);
        assert_eq!(request.reason, PermissionReason::OutsideWorkspace);

        let changed = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![target],
            false,
            b"changed-parameters".to_vec(),
        );
        let stale_grant = context(
            AgentMode::SandboxAuto,
            &path,
            false,
            &empty,
            true,
            request.operation_fingerprint,
            None,
        );
        assert_eq!(
            evaluate_permission(&stale_grant, &changed).action,
            PermissionAction::RequireApproval
        );
        Ok(())
    }

    #[test]
    fn plan_writes_require_approved_scope_and_snapshot() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspace");
        fs::create_dir(&path)?;
        let source = path.join("src");
        fs::create_dir(&source)?;
        let scope = [source.clone()];
        let write = operation(OperationClass::Write, source.join("new.rs"));
        let request = evaluate_permission(
            &context(AgentMode::Plan, &path, false, &scope, true, None, None),
            &write,
        );
        assert_eq!(request.action, PermissionAction::RequireApproval);
        assert_eq!(request.reason, PermissionReason::PlanApprovalRequired);
        let operation_approval_cannot_replace_plan_approval = evaluate_permission(
            &context(
                AgentMode::Plan,
                &path,
                false,
                &scope,
                true,
                request.operation_fingerprint,
                None,
            ),
            &write,
        );
        assert_eq!(
            operation_approval_cannot_replace_plan_approval.action,
            PermissionAction::RequireApproval
        );
        assert_eq!(
            operation_approval_cannot_replace_plan_approval.reason,
            PermissionReason::PlanApprovalRequired
        );

        let snapshot = evaluate_permission(
            &context(
                AgentMode::Plan,
                &path,
                true,
                &scope,
                true,
                request.operation_fingerprint,
                None,
            ),
            &write,
        );
        assert_eq!(snapshot.action, PermissionAction::RequireSnapshot);
        let allowed = evaluate_permission(
            &context(
                AgentMode::Plan,
                &path,
                true,
                &scope,
                true,
                request.operation_fingerprint,
                snapshot.operation_fingerprint,
            ),
            &write,
        );
        assert_eq!(allowed.action, PermissionAction::Allow);

        let outside_scope = operation(OperationClass::Write, path.join("docs/new.md"));
        let denied_scope = evaluate_permission(
            &context(AgentMode::Plan, &path, true, &scope, true, None, None),
            &outside_scope,
        );
        assert_eq!(denied_scope.action, PermissionAction::RequireApproval);
        assert_eq!(denied_scope.reason, PermissionReason::OutsideApprovedPlan);
        Ok(())
    }

    #[test]
    fn unsupported_auto_backend_cannot_write_and_high_risk_always_asks()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspace");
        fs::create_dir(&path)?;
        let empty = [];
        let write = operation(OperationClass::Write, path.join("new.txt"));
        let unsupported = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                false,
                None,
                None,
            ),
            &write,
        );
        assert_eq!(unsupported.action, PermissionAction::Deny);
        assert_eq!(
            unsupported.reason,
            PermissionReason::UnsupportedAutomaticControl
        );

        let high_risk = operation(OperationClass::HighRisk, path.join("system-setting"));
        let request = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &path,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &high_risk,
        );
        assert_eq!(request.action, PermissionAction::RequireApproval);
        assert_eq!(request.reason, PermissionReason::HighRiskOperation);
        Ok(())
    }

    #[test]
    fn path_prefix_siblings_are_outside_workspace() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspace");
        let sibling = temp.path().join("workspace-extra");
        fs::create_dir(&path)?;
        fs::create_dir(&sibling)?;
        let empty = [];
        let read = operation(OperationClass::ReadOnly, sibling.join("sibling.txt"));
        let decision = evaluate_permission(
            &context(AgentMode::Ask, &path, false, &empty, true, None, None),
            &read,
        );
        assert_eq!(decision.action, PermissionAction::RequireApproval);
        assert_eq!(decision.reason, PermissionReason::OutsideWorkspace);
        Ok(())
    }

    #[test]
    fn directory_symlink_write_outside_workspace_is_denied_after_resolution()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("workspace");
        let outside = temp.path().join("outside");
        fs::create_dir(&workspace)?;
        fs::create_dir(&outside)?;
        let outside = fs::canonicalize(outside)?;
        let link = workspace.join("linked-output");
        create_directory_link(&outside, &link)?;
        let target = link.join("result.txt");
        let empty = [];
        let write = operation(OperationClass::Write, target);
        let decision = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &workspace,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &write,
        );
        assert_eq!(decision.action, PermissionAction::Deny);
        assert_eq!(decision.reason, PermissionReason::OutsideWorkspace);
        assert!(decision.resolved_targets[0].starts_with(&outside));
        let approved = evaluate_permission(
            &context(
                AgentMode::SandboxAuto,
                &workspace,
                false,
                &empty,
                true,
                decision.operation_fingerprint,
                None,
            ),
            &write,
        );
        assert_eq!(approved.action, PermissionAction::Deny);
        assert_eq!(approved.reason, PermissionReason::OutsideWorkspace);
        Ok(())
    }

    #[test]
    fn full_auto_allows_workspace_delete_after_snapshot_but_blocks_escape() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let workspace = dir.path().join("ws");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&workspace)?;
        fs::create_dir_all(&outside)?;
        let inside_file = workspace.join("temp.ts");
        let outside_file = outside.join("secret.ts");
        fs::write(&inside_file, "x")?;
        fs::write(&outside_file, "y")?;
        let empty = Vec::new();

        let delete_inside = PermissionOperation::new(
            OperationClass::Delete,
            vec![PathBuf::from("temp.ts")],
            true,
            b"delete temp.ts".to_vec(),
        );
        let first = evaluate_permission(
            &context(
                AgentMode::FullAuto,
                &workspace,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &delete_inside,
        );
        assert_eq!(first.action, PermissionAction::RequireSnapshot);
        assert!(first.snapshot_required);

        let after_snap = evaluate_permission(
            &context(
                AgentMode::FullAuto,
                &workspace,
                false,
                &empty,
                true,
                None,
                first.operation_fingerprint,
            ),
            &delete_inside,
        );
        assert_eq!(after_snap.action, PermissionAction::Allow);

        let delete_outside = PermissionOperation::new(
            OperationClass::Delete,
            vec![outside_file],
            true,
            b"delete outside".to_vec(),
        );
        let escaped = evaluate_permission(
            &context(
                AgentMode::FullAuto,
                &workspace,
                false,
                &empty,
                true,
                None,
                None,
            ),
            &delete_outside,
        );
        assert_eq!(escaped.action, PermissionAction::Deny);
        assert_eq!(escaped.reason, PermissionReason::OutsideWorkspace);
        Ok(())
    }

    #[cfg(windows)]
    fn create_directory_link(target: &Path, link: &Path) -> io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }

    #[cfg(unix)]
    fn create_directory_link(target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }
}
