//! Scoped history or the dedicated desktop store. One bounded worker owns
//! SQLite and serialization outside the IPC runtime.
use crate::desktop::{Desktop, chat_number, session_mask};
use crate::reports::{ReportChange, ReportPage, ReportQuery, ReportTurn};
use crate::{ExecutionError, Result};
use flint_protocol::{
    ArtifactKind, BackendError, BlobRef, DesktopCommand, DesktopReply, EventPage, EventQuery,
    HistoryArtifact, HistoryBody, HistoryPage, HistoryQuery, HistoryTurn, Subscribe, WireU64,
};
use flint_storage::{Artifact, History, HistoryError, StoredText, Turn};
use std::sync::Arc;
use std::{
    path::Path,
    sync::mpsc::{self as std_mpsc, SyncSender},
    thread,
    time::Duration,
};
use tokio::sync::{Notify, mpsc, oneshot};

pub(crate) type Response = std::result::Result<Vec<u8>, BackendError>;
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// The connection holds this until its final write completes. Losing the
/// receiver (timeout or disconnect) must still wake the listener.
pub(crate) struct StopAfterReply(Arc<Notify>);

impl Drop for StopAfterReply {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

type CommandResponse = (Response, Option<StopAfterReply>);

enum Reply {
    Async(oneshot::Sender<Response>),
    Blocking(SyncSender<Response>),
}

impl Reply {
    fn send(self, response: Response) {
        match self {
            Self::Async(reply) => drop(reply.send(response)),
            Self::Blocking(reply) => drop(reply.send(response)),
        }
    }
}

enum Query {
    Turns(HistoryQuery),
    Events(EventQuery),
}

enum Read {
    Page(Query, Reply),
    Report(ReportQuery, oneshot::Sender<Response>),
    Command(
        flint_protocol::DesktopCommand,
        std::sync::Weak<()>,
        oneshot::Sender<CommandResponse>,
    ),
    Probe(
        String,
        oneshot::Sender<std::result::Result<crate::desktop::Probe, BackendError>>,
    ),
    Head(
        String,
        oneshot::Sender<std::result::Result<(u64, u64), BackendError>>,
    ),
}

impl Read {
    fn closed(&self) -> bool {
        match self {
            Self::Page(_, Reply::Async(reply)) | Self::Report(_, reply) => reply.is_closed(),
            Self::Probe(_, reply) => reply.is_closed(),
            Self::Command(_, _, reply) => reply.is_closed(),
            Self::Head(_, reply) => reply.is_closed(),
            Self::Page(_, Reply::Blocking(_)) => false,
        }
    }
}

pub struct SessionHistory {
    shutdown_requested: Arc<Notify>,
    search_ready: Option<tokio::sync::watch::Receiver<bool>>,
    session: Option<String>,
    replay: bool,
    input: mpsc::Sender<Read>,
    worker: thread::JoinHandle<Result<()>>,
}

fn unavailable() -> BackendError {
    BackendError::Unavailable {
        reason: "history reader unavailable".into(),
    }
}

fn rejected() -> BackendError {
    BackendError::Rejected {
        reason: "invalid session or history page".into(),
    }
}

impl SessionHistory {
    /// Trusted bootstrap only. The first query includes opening the read-only
    /// connection. Reuse it without holding transactions between client reads.
    pub fn bind(store: &Path, session: &str) -> Result<Self> {
        Self::bind_with_encoder(
            store,
            Some(session),
            |page| serde_json::to_vec(page).map_err(|_| unavailable()),
            None,
        )
    }

    /// Encode on the reader thread before the response enters the reply slot.
    pub(crate) fn bind_with_encoder(
        store: &Path,
        session: Option<&str>,
        encode: fn(&HistoryPage) -> Response,
        encode_events: Option<fn(&EventPage) -> Response>,
    ) -> Result<Self> {
        if session.is_some_and(|s| s.trim().is_empty() || s.len() > 256) {
            return Err(ExecutionError::State);
        }
        let store = store.to_owned();
        let mut desktop = if session.is_none() {
            Some(Desktop::open(&store)?)
        } else {
            None
        };
        let search_ready = desktop
            .as_ref()
            .map(Desktop::start_search_check)
            .transpose()?;
        let (input, mut queue) = mpsc::channel::<Read>(1);
        let shutdown_requested = Arc::new(Notify::new());
        let signal = Arc::clone(&shutdown_requested);
        let worker = thread::Builder::new()
            .name("flint-history".into())
            .spawn(move || {
                let mut connection = None;
                while let Some(read) = match desktop.as_mut() {
                    Some(owner) => owner.next_read(&mut queue),
                    None => queue.blocking_recv(),
                } {
                    if read.closed() {
                        continue;
                    }
                    let db = match &connection {
                        Some(db) => Ok(db),
                        None => History::read_only(&store)
                            .map(|db| &*connection.insert(db))
                            .map_err(|_| unavailable()),
                    };
                    match read {
                        Read::Probe(id, reply) => {
                            drop(
                                reply.send(
                                    desktop
                                        .as_ref()
                                        .ok_or_else(rejected)
                                        .and_then(|d| d.probe(&id)),
                                ),
                            );
                        }
                        Read::Command(command, connection, reply) => {
                            let shutdown = matches!(
                                command,
                                flint_protocol::DesktopCommand::Shutdown { .. }
                                    | flint_protocol::DesktopCommand::ApplyUpdate { .. }
                            );
                            let mut stop = None;
                            let response =
                                desktop.as_mut().ok_or_else(rejected).and_then(|desktop| {
                                    let result =
                                        desktop.execute_connected(command, connection, || {
                                            reply.is_closed()
                                        })?;
                                    if shutdown
                                        && matches!(
                                            result,
                                            flint_protocol::DesktopReply::Accepted {}
                                        )
                                    {
                                        stop = Some(StopAfterReply(Arc::clone(&signal)));
                                    }
                                    crate::ipc::encode_page(&result)
                                });
                            if stop.is_some() {
                                // Serialize admission and shutdown. Discard queued
                                // requests without ever executing another send.
                                queue.close();
                                drop(reply.send((response, stop)));
                                break;
                            }
                            drop(reply.send((response, None)));
                        }
                        Read::Head(bound_session, reply) => {
                            let revision = desktop
                                .as_ref()
                                .map_or(0, |d| d.queue_revision(&bound_session));
                            let head = db.and_then(|db| {
                                db.event_head(&bound_session)
                                    .map(|head| (head, revision))
                                    .map_err(|_| unavailable())
                            });
                            drop(reply.send(head));
                        }
                        Read::Report(query, reply) => {
                            // A diagnostic ping never runs desktop command maintenance
                            // (which may expire persisted Git or MCP approvals).
                            let result = desktop.as_ref().ok_or_else(rejected).and_then(
                                |desktop| match query {
                                    ReportQuery::Doctor {} => {
                                        crate::ipc::encode_page(&env!("CARGO_PKG_VERSION"))
                                    }
                                    ReportQuery::SessionCatalog {
                                        before,
                                        archived,
                                        workspace,
                                    } => catalog_report(db?, before, archived, workspace),
                                    ReportQuery::SessionTurns { query } => turns_report(db?, query),
                                    ReportQuery::SessionChanges { session_id, before } => {
                                        changes_report(db?, session_id, before)
                                    }
                                    ReportQuery::ExportWithThinking { session_id, cursor } => {
                                        let page = desktop.export_session(
                                            session_id,
                                            flint_protocol::ExportFormat::Json,
                                            cursor,
                                            true,
                                            || reply.is_closed(),
                                        )?;
                                        crate::ipc::encode_page(&page)
                                    }
                                },
                            );
                            drop(reply.send(result));
                        }
                        Read::Page(query, reply) => reply.send(db.and_then(|db| match query {
                            Query::Turns(query) => encode(&page(db, query)?),
                            Query::Events(query) => {
                                let encoder = encode_events.ok_or_else(rejected)?;
                                let snapshot = desktop
                                    .as_ref()
                                    .map(|d| d.queue_snapshot(&query.session_id));
                                let mut page = event_page(db, query)?;
                                page.follow_up_queue = snapshot;
                                encoder(&page)
                            }
                        })),
                    }
                }
                if let Some(desktop) = desktop {
                    desktop.shutdown()?;
                }
                Ok(())
            })?;
        Ok(Self {
            shutdown_requested,
            search_ready,
            session: session.map(str::to_owned),
            replay: encode_events.is_some(),
            input,
            worker,
        })
    }

    pub(crate) fn is_desktop(&self) -> bool {
        self.session.is_none()
    }
    fn allows(&self, id: &str) -> bool {
        match &self.session {
            Some(bound) => bound == id,
            None => chat_number(id).is_some(),
        }
    }

    fn parse_query(&self, json: &[u8]) -> std::result::Result<Query, BackendError> {
        if json.len() > 1024 {
            return Err(rejected());
        }
        if let Ok(query) = serde_json::from_slice::<HistoryQuery>(json)
            && self.allows(&query.session_id)
            && query.before != Some(0)
            && (1..=100).contains(&query.limit)
        {
            return Ok(Query::Turns(query));
        }
        if self.replay
            && let Ok(query) = serde_json::from_slice::<EventQuery>(json)
            && self.allows(&query.session_id)
            && (1..=100).contains(&query.limit)
        {
            return Ok(Query::Events(query));
        }
        Err(rejected())
    }

    pub async fn query(&self, json: &[u8]) -> Response {
        self.query_ipc(json, std::sync::Weak::new()).await.0
    }

    pub(crate) async fn stopping(&self) {
        self.shutdown_requested.notified().await;
    }

    pub(crate) async fn query_ipc(
        &self,
        json: &[u8],
        connection: std::sync::Weak<()>,
    ) -> CommandResponse {
        let mut stop = None;
        let result = tokio::time::timeout(QUERY_TIMEOUT, self.read(json, connection, &mut stop))
            .await
            .unwrap_or_else(|_| Err(unavailable()));
        (result, stop)
    }

    async fn read(
        &self,
        json: &[u8],
        connection: std::sync::Weak<()>,
        stop: &mut Option<StopAfterReply>,
    ) -> Response {
        let query = if self.replay
            && json.len() <= 1024
            && let Ok(Subscribe { cursor }) = serde_json::from_slice(json)
        {
            if !self.allows(&cursor.session_id) {
                return Err(rejected());
            }
            let after = cursor.after.unwrap_or(WireU64(0));
            self.wait_for_change(&cursor.session_id, after.0).await?;
            Query::Events(EventQuery {
                session_id: cursor.session_id,
                after,
                limit: 32,
            })
        } else if let Ok(query) = self.parse_query(json) {
            query
        } else if self.is_desktop()
            && self.replay
            && json.len() <= 1024
            && let Ok(report) = serde_json::from_slice::<ReportQuery>(json)
        {
            let (reply, response) = oneshot::channel();
            self.input
                .send(Read::Report(report, reply))
                .await
                .map_err(|_| unavailable())?;
            return response.await.map_err(|_| unavailable())?;
        } else if self.is_desktop() {
            let command = serde_json::from_slice(json).map_err(|_| rejected())?;
            // Do not occupy the single SQLite command slot while a large
            // catalog is checked. Older SearchHistory clients keep their
            // existing response format and IPC deadline.
            let wait = match command {
                DesktopCommand::SearchSessions { .. } => Some(Duration::from_millis(400)),
                DesktopCommand::SearchHistory { .. } => Some(QUERY_TIMEOUT),
                _ => None,
            };
            if let Some(wait) = wait
                && let Some(mut ready) = self.search_ready.clone()
                && tokio::time::timeout(wait, ready.wait_for(|done| *done))
                    .await
                    .is_err()
            {
                if matches!(command, DesktopCommand::SearchSessions { .. }) {
                    return crate::ipc::encode_page(&DesktopReply::SearchIndexing {});
                }
                return Err(unavailable());
            }
            if let flint_protocol::DesktopCommand::TestProvider { provider_id } = command {
                // Only key lookup uses the SQLite worker. A slow network cannot stall the journal.
                let (reply, response) = oneshot::channel();
                self.input
                    .send(Read::Probe(provider_id, reply))
                    .await
                    .map_err(|_| unavailable())?;
                let probe = response.await.map_err(|_| unavailable())??;
                return crate::ipc::encode_page(&probe.run().await?);
            }
            if let flint_protocol::DesktopCommand::FetchModels { provider_id } = command {
                let (reply, response) = oneshot::channel();
                self.input
                    .send(Read::Probe(provider_id, reply))
                    .await
                    .map_err(|_| unavailable())?;
                let probe = response.await.map_err(|_| unavailable())??;
                return crate::ipc::encode_page(&probe.fetch_models().await?);
            }
            let (reply, response) = oneshot::channel();
            self.input
                .send(Read::Command(command, connection, reply))
                .await
                .map_err(|_| unavailable())?;
            let (result, shutdown) = response.await.map_err(|_| unavailable())?;
            *stop = shutdown;
            return result;
        } else {
            return Err(rejected());
        };
        let (reply, response) = oneshot::channel();
        let read = Read::Page(query, Reply::Async(reply));
        // Only LocalHistoryServer enables replay. It admits at most eight
        // connections with one outstanding request each. Let those tasks wait
        // for the single slot within the existing query deadline. Public
        // in-process callers have no connection bound, so keep failing fast.
        if self.replay {
            self.input.send(read).await.map_err(|_| unavailable())?;
        } else {
            self.input.try_send(read).map_err(|_| unavailable())?;
        }
        response.await.map_err(|_| unavailable())?
    }

    // The durable journal is shared with other writer processes. Only check
    // its indexed head between reads, releasing the single worker while idle.
    async fn wait_for_change(
        &self,
        session: &str,
        after: u64,
    ) -> std::result::Result<(), BackendError> {
        let until = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut initial = None;
        while tokio::time::Instant::now() < until {
            let (reply, response) = oneshot::channel();
            self.input
                .send(Read::Head(session.to_owned(), reply))
                .await
                .map_err(|_| unavailable())?;
            let (head, revision) = response.await.map_err(|_| unavailable())??;
            if head != after || *initial.get_or_insert(revision) != revision {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    /// Blocking callers use a dedicated thread and a synchronous reply slot;
    /// the same one-slot admission and five-second bound apply.
    pub fn query_blocking(&self, json: &[u8]) -> Response {
        let query = self.parse_query(json)?;
        let (reply, response) = std_mpsc::sync_channel(1);
        self.input
            .try_send(Read::Page(query, Reply::Blocking(reply)))
            .map_err(|_| unavailable())?;
        response
            .recv_timeout(QUERY_TIMEOUT)
            .map_err(|_| unavailable())?
    }

    pub fn shutdown_blocking(self) -> Result<()> {
        drop(self.input);
        self.worker.join().map_err(|_| ExecutionError::Worker)?
    }

    pub async fn shutdown(self) -> Result<()> {
        tokio::task::spawn_blocking(move || self.shutdown_blocking())
            .await
            .map_err(|_| ExecutionError::Worker)?
    }
}

fn event_page(db: &History, query: EventQuery) -> std::result::Result<EventPage, BackendError> {
    let head = db
        .event_head(&query.session_id)
        .map_err(|_| unavailable())?;
    let remaining = head.checked_sub(query.after.0).ok_or_else(rejected)?;
    // Freeze the upper bound even if another writer appends during this query.
    let events = if remaining == 0 {
        Vec::new()
    } else {
        let limit = remaining.min(u64::from(query.limit)) as u32;
        let events = db
            .events_after(&query.session_id, query.after.0, limit)
            .map_err(|_| unavailable())?;
        if events.is_empty() {
            return Err(unavailable());
        }
        events
    };
    Ok(EventPage {
        head: WireU64(head),
        events,
        follow_up_queue: None,
    })
}

fn catalog_report(
    db: &History,
    before: Option<u32>,
    archived: bool,
    workspace: Option<u32>,
) -> Response {
    if let Some(id) = workspace
        && db.workspace(id).map_err(|_| unavailable())?.is_none()
    {
        return Err(BackendError::Rejected {
            reason: "工作区不存在".into(),
        });
    }
    let (mut items, next_before) = db
        .chat_sessions_in(before, archived)
        .map_err(|_| unavailable())?;
    if let Some(id) = workspace {
        items.retain(|chat| chat.workspace_id == Some(id));
    }
    let mask = session_mask(db);
    for chat in &mut items {
        chat.model = None;
        // CLI previews do not display tags or run the desktop tag redactor.
        chat.tags = None;
        chat.label = mask(std::mem::take(&mut chat.label));
    }
    crate::ipc::encode_page(&ReportPage { items, next_before })
}

fn check_report_session(
    db: &History,
    session: &str,
    before: Option<u32>,
) -> std::result::Result<(), BackendError> {
    let id = chat_number(session).ok_or_else(rejected)?;
    if before == Some(0) {
        return Err(rejected());
    }
    if !db.has_chat(id).map_err(|_| unavailable())? {
        return Err(BackendError::Rejected {
            reason: "会话不存在".into(),
        });
    }
    Ok(())
}

fn turns_report(db: &History, query: HistoryQuery) -> Response {
    check_report_session(db, &query.session_id, query.before)?;
    if !(1..=20).contains(&query.limit) {
        return Err(rejected());
    }
    let HistoryPage {
        session_id,
        turns,
        next_before,
    } = page(db, query)?;
    let mask = session_mask(db);
    let items = turns
        .into_iter()
        .map(|turn| ReportTurn {
            number: turn.number,
            state: turn.ask_state,
            user: mask(turn.user_text),
            assistant: mask(turn.assistant_text),
            artifacts: turn.artifacts.len(),
        })
        .collect();
    crate::ipc::encode_page(&(session_id, ReportPage { items, next_before }))
}

fn changes_report(db: &History, session_id: String, before: Option<u32>) -> Response {
    check_report_session(db, &session_id, before)?;
    let (files, next_before) = db.changes(&session_id, before).map_err(|_| unavailable())?;
    let mask = session_mask(db);
    let items = files
        .into_iter()
        .map(|file| ReportChange {
            number: file.number,
            path: mask(file.path),
            undone: file.undone,
        })
        .collect();
    crate::ipc::encode_page(&(session_id, ReportPage { items, next_before }))
}

fn page(db: &History, query: HistoryQuery) -> std::result::Result<HistoryPage, BackendError> {
    let turns = db
        .bounded_page(&query.session_id, query.before, query.limit)
        .map_err(|error| match error {
            HistoryError::PageBudget => BackendError::Rejected {
                reason: "history page too large; request fewer turns".into(),
            },
            _ => unavailable(),
        })?;
    let next_before = turns
        .last()
        .filter(|turn| turns.len() == query.limit as usize && turn.number > 1)
        .map(|turn| turn.number);
    Ok(HistoryPage {
        session_id: query.session_id,
        turns: turns.into_iter().map(turn).collect(),
        next_before,
    })
}

fn turn(record: Turn) -> HistoryTurn {
    HistoryTurn {
        number: record.number,
        user_text: record.user_text,
        assistant_text: record.assistant_text,
        ask_state: record.ask_state,
        task_id: record.task_id,
        turn_id: record.turn_id,
        artifacts: record.artifacts.into_iter().map(artifact).collect(),
    }
}

pub(crate) fn artifact(record: Artifact) -> HistoryArtifact {
    let body = match record.body {
        StoredText::Inline(text) => HistoryBody::Inline { text },
        StoredText::External {
            hash,
            bytes,
            preview,
        } => HistoryBody::External {
            blob: BlobRef {
                hash: hash.to_hex().to_string(),
                bytes: WireU64(bytes),
                preview,
                media_type: match record.kind {
                    ArtifactKind::Tool => "text/plain",
                    ArtifactKind::Diff => "text/x-diff",
                }
                .into(),
            },
        },
    };
    HistoryArtifact {
        call_id: record.call_id,
        kind: record.kind,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn search_preparation_keeps_the_catalog_available() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut history =
            SessionHistory::bind_with_encoder(root.path(), None, crate::ipc::encode_page, None)?;
        let (signal, pending) = tokio::sync::watch::channel(false);
        history.search_ready = Some(pending);
        let search = br#"{"type":"SearchSessions","query":"needle","limit":1,"pinned_only":false}"#;
        let sessions = br#"{"type":"Sessions"}"#;
        let (result, catalog) = tokio::join!(history.query(search), history.query(sessions));
        assert!(matches!(
            serde_json::from_slice(&catalog.expect("catalog")[1..]),
            Ok(DesktopReply::Sessions { .. })
        ));
        assert!(matches!(
            serde_json::from_slice(&result.expect("progress")[1..]),
            Ok(DesktopReply::SearchIndexing {})
        ));
        signal.send_replace(true);
        let result = history.query(search).await.expect("verified results");
        assert!(matches!(
            serde_json::from_slice(&result[1..]),
            Ok(DesktopReply::SessionSearchResults { .. })
        ));
        history.shutdown().await
    }
}
