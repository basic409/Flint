//! Blocking persistence primitives. Use from a dedicated worker, not an async executor thread.
mod blob;

pub use blob::{BlobStore, StoredBytes, StoredText, VerifiedBlob};

mod history;
pub use history::{
    Artifact, ArtifactKind, AskOutcome, AskState, AskWriter, BeforeImage, ChangeRow, History,
    HistoryError, NativeEffect, PendingChange, PermissionRequestRecord, PermissionRequestState,
    PermissionRevocation, RedoFile, RedoImage, SnapshotFile, SnapshotRecord, StopHookCheckRecord,
    StopHookCheckState, StopHookRunRecord, StopHookRunState, SummaryBatch, Turn,
    UnconfirmedNativeEffect, UndoFile, UsageRecord, UsageScope, UsageStatistics, UsageTotals,
    UsageWrite, WriteBatch,
};
pub use history::{BlobPruneReport, DEFAULT_BLOB_GRACE_PERIOD, IntegrityReport};
pub use history::{CheckoutOwner, CheckoutRow};
pub use history::{CliAdapter, CodePlan, CodeStep, TurnImage, WorktreeRecord, mcp_binding};
pub use history::{SnapshotRow, snapshot_diff};

/// A desktop chat's objective and ordered acceptance checklist.
/// Convert to JSON with `serde_json::Value::from(&goal)` and back with
/// `SessionGoalRecord::try_from(&value)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGoalRecord {
    /// Nonblank, up to 512 Unicode scalar values.
    pub objective: String,
    /// Up to 20 entries with distinct IDs.
    pub criteria: Vec<GoalCriterion>,
    pub status: GoalStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalCriterion {
    /// Stable ID of 1 to 64 characters, without whitespace or controls.
    pub id: String,
    /// Nonblank, up to 256 Unicode scalar values.
    pub text: String,
    pub done: bool,
}

/// Completion is explicit, independent of individual checkmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    Active,
    Completed,
}
