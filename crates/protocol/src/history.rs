//! Read-only session history. A page contains no filesystem locations or expanded Blobs.
use crate::{BlobRef, EventDelta, InlineText, Payload, SessionCursor, TaskState, WireU64};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum AskState {
    Streaming,
    Answered,
    Cancelled,
    TimedOut,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum ArtifactKind {
    Tool,
    Diff,
}

impl AskState {
    /// The same fixed wire diagnostics are used for live delivery and replay. A
    /// completed Ask does not complete (or share an ID with) a sandbox execution.
    pub fn status_events(&self) -> impl Iterator<Item = Payload> {
        let (state, diagnostic) = match self {
            Self::Streaming => (TaskState::Running, None),
            Self::Answered => (TaskState::Completed, None),
            Self::Cancelled => (TaskState::Cancelled, None),
            Self::TimedOut => (
                TaskState::Failed,
                Some(("ask_timeout", "模型请求超时，本轮已停止。")),
            ),
            Self::Failed => (
                TaskState::Failed,
                Some(("ask_failed", "Ask did not produce a complete answer")),
            ),
            Self::Interrupted => (
                TaskState::Failed,
                Some(("ask_interrupted", "Ask owner stopped before publication")),
            ),
        };
        diagnostic
            .map(|(code, message)| Payload::Error {
                code: code.into(),
                message: message.into(),
                retryable: false,
            })
            .into_iter()
            .chain([Payload::TaskStateChanged { state }])
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub session_id: String,
    /// Exclusive turn number. Null starts at the most recent turn.
    pub before: Option<u32>,
    /// Between 1 and 100, enforced by the host.
    pub limit: u32,
}

/// A required exclusive cursor distinguishes event replay from turn pagination.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EventQuery {
    pub session_id: String,
    pub after: WireU64,
    pub limit: u32,
}

/// One demand-driven subscription read. Returns an EventPage when the
/// journal advances or an empty heartbeat at the current head on timeout.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Subscribe {
    pub cursor: SessionCursor,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EventPage {
    pub head: WireU64,
    pub events: Vec<EventDelta>,
    /// Ephemeral desktop state, independent of the durable event cursor.
    #[serde(default)]
    pub follow_up_queue: Option<FollowUpQueueSnapshot>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FollowUpQueueSnapshot {
    pub session_id: String,
    pub entries: Vec<QueuedFollowUp>,
    #[serde(default)]
    pub aborted_reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct QueuedFollowUp {
    /// Also the task and turn ID when dispatched.
    pub queue_id: String,
    /// One-based FIFO position.
    pub position: u32,
    pub preview: String,
    pub created_at_ms: WireU64,
}

/// Trusted launch input, never accepted over the read-only history endpoint.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct WorktreeJob {
    pub prompt: String,
    pub writes: Vec<FileWrite>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FileWrite {
    pub name: String,
    pub text: String,
}

/// Numeric traces from the explicitly launched desktop benchmark. No message
/// content, filesystem paths or WebView-selected output destinations.
#[derive(Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenderTrace {
    pub times: Vec<f64>,
    pub counts: Vec<u32>,
    pub switches: Vec<f64>,
    pub long_tasks: Vec<(f64, f64)>,
    pub start_ms: WireU64,
    pub end_ms: WireU64,
    pub tokens: u32,
    pub first: Vec<u32>,
    pub reversals: Vec<u32>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct HistoryPage {
    pub session_id: String,
    /// Newest first. A full page supplies a cursor, not a promise of more turns.
    pub turns: Vec<HistoryTurn>,
    pub next_before: Option<u32>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct HistoryTurn {
    pub number: u32,
    pub user_text: String,
    pub assistant_text: String,
    pub ask_state: Option<AskState>,
    /// Opaque task identity shared with live `EventDelta` events. Null for
    /// legacy records and local turns that never had a wire identity.
    pub task_id: Option<String>,
    /// Opaque turn identity shared with live `EventDelta` events. Null for
    /// legacy records and local turns that never had a wire identity.
    pub turn_id: Option<String>,
    pub artifacts: Vec<HistoryArtifact>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct HistoryArtifact {
    pub call_id: String,
    pub kind: ArtifactKind,
    pub body: HistoryBody,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type")]
pub enum HistoryBody {
    Inline { text: InlineText },
    External { blob: BlobRef },
}
