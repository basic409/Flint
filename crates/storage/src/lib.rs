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
pub use history::{CheckoutOwner, CheckoutRow};
pub use history::{CliAdapter, CodePlan, CodeStep, TurnImage, WorktreeRecord, mcp_binding};
pub use history::{SnapshotRow, snapshot_diff};
