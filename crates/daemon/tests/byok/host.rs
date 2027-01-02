use super::{Test, credential, full_body, read_request, server};
use flint_core::{ApiKey, ProviderFormat};
use flint_daemon::{
    ExecutionError,
    byok::{AskConfig, ByokAskBackend},
};
use flint_protocol::{
    AgentBackend, AgentMode, BackendControl, BackendError, EngineKind, EventDelta, EventStream,
    HistoryPage, HistoryQuery, ModelRole, Payload, SessionCursor, StartTask, TaskState, WireU64,
};
use flint_storage::{AskState, History, UsageScope};
use futures_util::StreamExt;
use std::{
    io::Write,
    net::TcpListener,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tokio::time::timeout;

fn config(endpoint: String) -> AskConfig {
    AskConfig {
        endpoint,
        format: ProviderFormat::OpenAiCompatible,
        api_key: ApiKey::new(credential()),
        provider: "fixture".into(),
        model: "model".into(),
        role: ModelRole::Planner,
        system: None,
        reasoning_effort: None,
        max_tokens: 4096,
        timeout: Duration::from_secs(5),
        context_limit: None,
        pricing: None,
    }
}

fn ask(id: &str) -> StartTask {
    StartTask {
        session_id: "对话".into(),
        task_id: id.into(),
        turn_id: format!("turn-{id}"),
        mode: AgentMode::Ask,
        prompt: "你好".into(),
    }
}

fn cursor(after: u64) -> SessionCursor {
    SessionCursor {
        session_id: "对话".into(),
        after: Some(WireU64(after)),
    }
}

const EVENT_WAIT: Duration = Duration::from_secs(8);

async fn next(stream: &mut EventStream) -> EventDelta {
    timeout(EVENT_WAIT, stream.next())
        .await
        .expect("event deadline")
        .expect("event")
        .expect("read delta")
}

async fn collect(stream: EventStream) -> Vec<EventDelta> {
    timeout(
        Duration::from_secs(8),
        stream.map(|e| e.expect("read delta")).collect(),
    )
    .await
    .expect("stream deadline")
}

#[tokio::test]
async fn passive_health_never_changes_dispatch_billing_or_replay() -> Test {
    check_passive_health(false).await?;
    check_passive_health(true).await
}

async fn check_passive_health(transient_error: bool) -> Test {
    use flint_core::ByokSseDecoder;
    use flint_protocol::ReasoningEffort;
    use serde_json::{Value, json};

    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let mut route = config(format!("http://{}/stream", listener.local_addr()?));
    route.model = "gpt-5".into();
    route.reasoning_effort = Some(ReasoningEffort::High);
    route.pricing = Some(pricing_for(&route.model));
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("chat request");
        let original = read_request(&mut socket);
        let request: Value = serde_json::from_slice(&original).expect("body");
        assert_eq!(request["reasoning_effort"], "high");
        assert!(request.get("top_p").is_none());
        let reply = |socket: &mut std::net::TcpStream, body: &str| {
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .expect("send stream");
        };
        if transient_error {
            // An error before output permits a retry and contributes no signals.
            reply(
                &mut socket,
                "data: {\"error\":{\"code\":\"server_error\"},\"model\":\"gpt-5-nano\",\"top_p\":0.2}\n\n",
            );
            drop(socket);
            (socket, _) = listener.accept().expect("retry");
            assert_eq!(read_request(&mut socket), original);
        }
        // A gateway can echo sensitive data even in a plausible model ID.
        let delta = json!({"model":format!("gpt-5-mini-{}", credential()), "top_p":0.75,
            "choices":[{"delta":{"content":"回答"}}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":10,
            "prompt_tokens_details":{"cached_tokens":0},"completion_tokens":500,
            "completion_tokens_details":{"reasoning_tokens":0}}});
        let body = format!("data: {delta}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
        reply(&mut socket, &body);
        listener
    });
    let mut signals = ByokSseDecoder::subscribe_health();
    let host = ByokAskBackend::open(dir.path(), "对话", route).await?;
    let events = collect(host.start(ask("health")).await.expect("start")).await;
    let replay = host.subscribe(cursor(0)).await.expect("replay");
    host.shutdown().await?;
    assert_eq!(events.len(), 4);
    assert!(matches!(
        events[3].payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    let listener = worker.join().expect("fixture");
    listener.set_nonblocking(true)?;
    assert_eq!(
        listener.accept().expect_err("extra request").kind(),
        std::io::ErrorKind::WouldBlock
    );

    assert_eq!(events, collect(replay).await);
    assert!(matches!(&events[1].payload, Payload::TextDelta { text } if text == "回答"));
    let Payload::UsageUpdated { usage } = &events[2].payload else {
        panic!("missing usage")
    };
    assert_eq!(usage.model, "gpt-5");
    assert_eq!(usage.output_tokens, Some(500));
    assert_eq!(usage.reasoning_tokens, Some(0));
    let cost = usage.cost.as_ref().expect("requested model's price");
    assert_eq!(cost.original_cost.as_deref(), Some("0.00202"));
    assert_eq!(cost.display_cost.as_deref(), Some("0.021210"));
    let ledger =
        History::read_only(dir.path())?.usage_page(UsageScope::Session("对话"), None, 5)?;
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].usage, **usage);
    let chat = ProviderFormat::OpenAiCompatible;
    assert_eq!(
        signals.try_recv()?,
        (chat, json!({"signal":"TopPMismatch","observed":0.75}))
    );
    assert_eq!(
        signals.try_recv()?,
        (
            chat,
            json!({
                "signal":"ModelSubstituted","requested":"gpt-5","returned":"gpt-5-mini"
            })
        )
    );
    assert_eq!(
        signals.try_recv(),
        Ok((chat, json!({"signal":"ReasoningCollapsed"})))
    );
    assert!(signals.is_empty());
    Ok(())
}

#[tokio::test]
async fn restricted_host_rejects_other_modes_sessions_invalid_ids_and_excess_readers() -> Test {
    let dir = tempfile::tempdir()?;
    let unused = || config("http://127.0.0.1:1/unused".into());
    let host = ByokAskBackend::open(dir.path(), "对话", unused()).await?;
    let backend: &dyn AgentBackend = &host;
    let caps = backend.capabilities();
    assert_eq!(caps.kind, EngineKind::Byok);
    assert_eq!(caps.modes, [AgentMode::Ask]);
    assert!(!caps.can_pause && !caps.can_resume && !caps.can_intercept_effects);
    assert!(matches!(
        ByokAskBackend::open(dir.path(), "other", unused()).await,
        Err(ExecutionError::Busy)
    ));
    for mode in [AgentMode::Plan, AgentMode::SandboxAuto] {
        assert!(matches!(
            backend.start(StartTask { mode, ..ask("t") }).await,
            Err(BackendError::Unsupported { .. })
        ));
    }
    for task in [
        ask(""),
        ask("../x"),
        ask(&"t".repeat(257)),
        StartTask {
            session_id: "other".into(),
            ..ask("t")
        },
        StartTask {
            turn_id: " ".into(),
            ..ask("t")
        },
        StartTask {
            prompt: " ".into(),
            ..ask("t")
        },
        StartTask {
            prompt: "界".repeat(65536),
            ..ask("t")
        },
    ] {
        assert!(matches!(
            backend.start(task).await,
            Err(BackendError::Rejected { .. })
        ));
    }
    for control in [
        BackendControl::Pause {
            task_id: "t".into(),
        },
        BackendControl::Resume {
            task_id: "t".into(),
            checkpoint_id: "old".into(),
        },
        BackendControl::Reply {
            task_id: "t".into(),
            request_id: "r".into(),
            approved: true,
        },
    ] {
        assert!(matches!(
            backend.control(control).await,
            Err(BackendError::Unsupported { .. })
        ));
    }
    assert!(matches!(
        backend
            .subscribe(SessionCursor {
                session_id: "other".into(),
                after: None
            })
            .await,
        Err(BackendError::Rejected { .. })
    ));
    assert!(matches!(
        backend.subscribe(cursor(1)).await,
        Err(BackendError::Rejected { .. })
    ));
    let mut held = Vec::new();
    for _ in 0..8 {
        held.push(backend.subscribe(cursor(0)).await.expect("reader"));
    }
    assert!(matches!(
        backend.subscribe(cursor(0)).await,
        Err(BackendError::Unavailable { .. })
    ));
    assert!(matches!(
        backend.start(ask("no-capacity")).await,
        Err(BackendError::Unavailable { .. })
    ));
    drop(held);
    assert!(backend.subscribe(cursor(0)).await.is_ok());
    host.shutdown().await?;
    assert!(
        History::read_only(dir.path())?
            .page("对话", None, 1)?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn terminal_turn_releases_reader_before_the_stream_is_polled_again() -> Test {
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) = server(full_body());
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let mut subscriptions = Vec::new();
    for _ in 0..7 {
        subscriptions.push(host.subscribe(cursor(0)).await.expect("session reader"));
    }
    let mut turn = host.start(ask("first")).await.expect("eighth reader");
    assert!(matches!(
        host.subscribe(cursor(0)).await,
        Err(BackendError::Unavailable { .. })
    ));
    for sequence in 1..=3 {
        assert_eq!(next(&mut turn).await.sequence, WireU64(sequence));
    }
    let terminal = next(&mut turn).await;
    assert!(matches!(
        terminal.payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    worker.join().expect("server");
    let mut replay = host
        .subscribe(cursor(3))
        .await
        .expect("terminal freed the eighth slot");
    assert_eq!(next(&mut replay).await, terminal);
    assert!(matches!(
        host.subscribe(cursor(4)).await,
        Err(BackendError::Unavailable { .. })
    ));
    assert!(turn.next().await.is_none());
    host.shutdown().await?;
    assert!(collect(replay).await.is_empty());
    Ok(())
}

// Only on failure. Read the journal head and request outcome in one WAL
// snapshot without loading prompts, provider payloads or error messages.
async fn replay_snapshot(root: &Path) -> String {
    let path = root.join("history.sqlite3");
    let result = tokio::task::spawn_blocking(move || {
        let db = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.query_row(
            "WITH journal AS (
                 SELECT sequence, timestamp_ms - LAG(timestamp_ms) OVER (ORDER BY sequence) AS gap
                 FROM session_events WHERE session_id=?1
             )
             SELECT (SELECT COALESCE(MAX(sequence),0) FROM journal),
                    state, resolved_at_ms - started_at_ms, (SELECT MAX(gap) FROM journal)
             FROM ask_requests WHERE session_id=?1 AND turn_no=1",
            ["对话"],
            |row| {
                let head: i64 = row.get(0)?;
                let state: String = row.get(1)?;
                let span: Option<i64> = row.get(2)?;
                let gap: Option<i64> = row.get(3)?;
                Ok(format!(
                    "db_head={head} ask_state={state} db_span_ms={span:?} max_event_gap_ms={gap:?}"
                ))
            },
        )
    })
    .await;
    match result {
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(_)) => "snapshot=sqlite_error".into(),
        Err(_) => "snapshot=worker_error".into(),
    }
}

enum ReplayResponse {
    Full,
    Truncated,
    Paused(std::sync::mpsc::Receiver<()>),
}

// The shared cancellation fixture tolerates write failures. Check every write
// here and keep the socket alive until the client has closed its side.
fn replay_server(response: ReplayResponse) -> (String, thread::JoinHandle<()>) {
    use std::{io::Read, net::Shutdown};

    let token = "data: {\"choices\":[{\"delta\":{\"content\":\"文\"}}]}\n\n";
    let mut body = token.repeat(200).into_bytes();
    body.extend(full_body());

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let endpoint = format!("http://{}/stream", listener.local_addr().expect("address"));
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept replay");
        socket
            .set_read_timeout(Some(EVENT_WAIT))
            .expect("read deadline");
        socket
            .set_write_timeout(Some(EVENT_WAIT))
            .expect("write deadline");
        read_request(&mut socket);
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .expect("write replay headers");
        // A fault injection still advertises the full response length.
        match response {
            ReplayResponse::Full => socket.write_all(&body).expect("write replay response"),
            ReplayResponse::Truncated | ReplayResponse::Paused(_) => {
                let (prefix, tail) = body.split_at(8192);
                socket.write_all(prefix).expect("write replay prefix");
                if let ReplayResponse::Paused(resume) = response {
                    resume.recv_timeout(EVENT_WAIT).expect("resume response");
                    socket.write_all(tail).expect("write replay tail");
                }
            }
        }
        socket.shutdown(Shutdown::Write).expect("finish response");
        assert_eq!(socket.read(&mut [0; 1]).expect("client EOF"), 0);
    });
    (endpoint, worker)
}

#[tokio::test]
async fn interrupted_replay_response_fails_at_the_durable_prefix_without_an_answer() -> Test {
    let dir = tempfile::tempdir()?;
    // 8192 bytes contain 167 complete 49-byte deltas and part of the next one.
    let (endpoint, worker) = replay_server(ReplayResponse::Truncated);
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let mut live = host.start(ask("first")).await.expect("start");
    assert_eq!(next(&mut live).await.sequence, WireU64(1));
    drop(live);
    let replay = host.subscribe(cursor(1)).await.expect("reconnect");
    host.shutdown().await?;
    tokio::task::spawn_blocking(move || worker.join().expect("server")).await?;
    let events = collect(replay).await;
    assert_eq!(events.len(), 169);
    assert!(events[..167].iter().all(|event| matches!(
        &event.payload, Payload::TextDelta { text } if text == "文"
    )));
    assert!(matches!(&events[167].payload, Payload::Error { code, .. } if code == "ask_failed"));
    assert_eq!(events[168].sequence, WireU64(170));
    assert!(matches!(
        events[168].payload,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    ));
    let db = History::read_only(dir.path())?;
    let turn = db.page("对话", None, 1)?.remove(0);
    assert_eq!(db.event_head("对话")?, 170);
    assert_eq!(turn.ask_state, Some(AskState::Failed));
    assert!(turn.assistant_text.is_empty());
    let totals = db.usage_totals(UsageScope::Session("对话"))?;
    assert_eq!(totals.request_count, 1);
    assert_eq!(totals.output_tokens, None);
    Ok(())
}

#[tokio::test]
async fn paused_replay_resumes_after_a_split_frame_and_stops_at_the_old_owner_head() -> Test {
    let dir = tempfile::tempdir()?;
    let (release, resume) = std::sync::mpsc::sync_channel(1);
    let (endpoint, worker) = replay_server(ReplayResponse::Paused(resume));
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let slow = host.subscribe(cursor(0)).await.expect("slow reader");
    let mut live = host.start(ask("first")).await.expect("start");
    let mut seen = Vec::new();
    for sequence in 1..=168 {
        let event = next(&mut live).await;
        assert_eq!(event.sequence, WireU64(sequence));
        if sequence > 1 {
            assert!(matches!(&event.payload, Payload::TextDelta { text } if text == "文"));
        }
        seen.push(event);
    }
    drop(live);
    // Withhold the tail until a new subscription is exactly at the durable head.
    for invalid in [169, i64::MAX as u64, u64::MAX] {
        assert!(matches!(
            host.subscribe(cursor(invalid)).await,
            Err(BackendError::Rejected { .. })
        ));
    }
    let replay = host.subscribe(cursor(168)).await.expect("resume");
    release.send(())?;
    host.shutdown().await?;
    tokio::task::spawn_blocking(move || worker.join().expect("server")).await?;
    seen.extend(collect(replay).await);
    assert_eq!(seen.len(), 204);
    assert!(matches!(
        seen[203].payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));

    let (endpoint, peer) = server(full_body());
    let reopened = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let second = collect(reopened.start(ask("second")).await.expect("second")).await;
    reopened.shutdown().await?;
    peer.join().expect("second response");
    assert_eq!(second.len(), 4);
    assert_eq!(second[0].sequence, WireU64(205));
    assert_eq!(collect(slow).await, seen);
    let db = History::read_only(dir.path())?;
    assert_eq!(
        db.page("对话", Some(2), 1)?[0].assistant_text,
        format!("{}你好", "文".repeat(200))
    );
    let totals = db.usage_totals(UsageScope::Session("对话"))?;
    assert_eq!(totals.request_count, 2);
    assert_eq!(
        (totals.input_tokens, totals.output_tokens),
        (Some(24), Some(8))
    );
    Ok(())
}

#[tokio::test]
async fn slow_reader_and_reconnect_replay_all_durable_events_without_rebilling() -> Test {
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) = replay_server(ReplayResponse::Full);
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint.clone())).await?;
    let mut slow = host
        .subscribe(SessionCursor {
            session_id: "对话".into(),
            after: None,
        })
        .await
        .expect("subscribe");
    let started = Instant::now();
    let read = async |stream: &mut EventStream, reader: &str, last: u64| {
        let waiting = Instant::now();
        let reason = match timeout(EVENT_WAIT, stream.next()).await {
            Ok(Some(Ok(event))) => return event,
            Ok(Some(Err(_))) => "read delta failed",
            Ok(None) => "unexpected EOF",
            Err(_) => "event deadline",
        };
        let elapsed = started.elapsed();
        let waited = waiting.elapsed();
        let snapshot = replay_snapshot(dir.path()).await;
        panic!(
            "{reason}: reader={reader} expected={} last={last} elapsed={elapsed:?} waited={waited:?} {snapshot}",
            last + 1
        );
    };
    let mut live = host.start(ask("first")).await.expect("start");
    let mut last = read(&mut live, "live", 0).await.sequence;
    assert_eq!(last, WireU64(1));
    drop(live);
    let mut resumed = host.subscribe(cursor(1)).await.expect("reconnect");
    let mut events = Vec::new();
    for sequence in 2..=204 {
        let event = read(&mut resumed, "resumed", last.0).await;
        assert_eq!(event.sequence, WireU64(sequence));
        last = event.sequence;
        assert_eq!(event.task_id, "first");
        assert_eq!(event.turn_id, "turn-first");
        // A session subscription stays open after the turn ends. Waiting for
        // another event here would hide a producer failure behind a read timeout.
        if let Payload::TaskStateChanged { state } = &event.payload
            && (sequence != 204 || *state != TaskState::Completed)
        {
            let elapsed = started.elapsed();
            let snapshot = replay_snapshot(dir.path()).await;
            // Release the SQLite handles before TempDir cleans up on Windows.
            let shutdown_ok = host.shutdown().await.is_ok();
            panic!(
                "unexpected turn state: reader=resumed expected=Completed@204 last={sequence} \
                 state={state:?} elapsed={elapsed:?} {snapshot} shutdown_ok={shutdown_ok}"
            );
        }
        events.push(event);
        // Drop partially consumed pages and reconnect just before the terminal.
        if matches!(sequence, 32 | 97 | 168 | 203) {
            drop(resumed);
            resumed = host.subscribe(cursor(last.0)).await.expect("resume cursor");
        }
    }
    assert!(
        matches!(&events[201].payload, Payload::UsageUpdated { usage } if usage.input_tokens == Some(12))
    );
    assert!(matches!(
        events[202].payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    assert!(matches!(
        host.start(ask("first")).await,
        Err(BackendError::Rejected { .. })
    ));
    host.shutdown().await?;
    tokio::task::spawn_blocking(move || worker.join().expect("server")).await?;
    assert_eq!(read(&mut slow, "slow", 0).await.sequence, WireU64(1));
    assert_eq!(collect(slow).await, events);
    assert!(collect(resumed).await.is_empty());
    let history = History::read_only(dir.path())?;
    assert_eq!(
        history.page("对话", None, 1)?[0].assistant_text,
        format!("{}你好", "文".repeat(200))
    );
    assert_eq!(
        history
            .usage_totals(UsageScope::Session("对话"))?
            .request_count,
        1
    );
    let reopened = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let replay = reopened.subscribe(cursor(1)).await.expect("reopen");
    assert!(matches!(
        reopened.start(ask("first")).await,
        Err(BackendError::Rejected { .. })
    ));
    reopened.shutdown().await?;
    assert_eq!(collect(replay).await, events);
    let totals = history.usage_totals(UsageScope::Session("对话"))?;
    assert_eq!(totals.request_count, 1);
    assert_eq!(totals.input_tokens, Some(12));
    assert_eq!(totals.output_tokens, Some(4));
    Ok(())
}

#[tokio::test]
async fn bound_history_pages_asks_with_the_same_wire_identities_as_live_events() -> Test {
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let endpoint = format!("http://{}/stream", listener.local_addr()?);
    let body = full_body();
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().expect("accept ask");
            read_request(&mut socket);
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .expect("response headers");
            socket.write_all(&body).expect("response body");
        }
    });
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let first = collect(host.start(ask("first")).await.expect("first admitted")).await;
    let second = collect(host.start(ask("second")).await.expect("second admitted")).await;
    worker.join().expect("server");
    for (events, task, turn) in [
        (&first, "first", "turn-first"),
        (&second, "second", "turn-second"),
    ] {
        assert!(!events.is_empty());
        assert!(
            events
                .iter()
                .all(|event| event.task_id == task && event.turn_id == turn)
        );
    }
    let request = |before, limit| HistoryQuery {
        session_id: "对话".into(),
        before,
        limit,
    };
    let response = host
        .history()
        .query(&serde_json::to_vec(&request(None, 1))?)
        .await
        .expect("latest history page");
    let latest: HistoryPage = serde_json::from_slice(&response)?;
    assert_eq!(latest.next_before, Some(2));
    let turn = &latest.turns[0];
    assert_eq!(turn.number, 2);
    assert_eq!(turn.user_text, "你好");
    assert_eq!(turn.assistant_text, "你好");
    assert_eq!(turn.ask_state, Some(AskState::Answered));
    assert_eq!(turn.task_id.as_deref(), Some("second"));
    assert_eq!(turn.turn_id.as_deref(), Some("turn-second"));
    let response = host
        .history()
        .query(&serde_json::to_vec(&request(latest.next_before, 1))?)
        .await
        .expect("older history page");
    let older: HistoryPage = serde_json::from_slice(&response)?;
    assert_eq!(older.next_before, None);
    let turn = &older.turns[0];
    assert_eq!(turn.number, 1);
    assert_eq!(turn.assistant_text, "你好");
    assert_eq!(turn.ask_state, Some(AskState::Answered));
    assert_eq!(turn.task_id.as_deref(), Some("first"));
    assert_eq!(turn.turn_id.as_deref(), Some("turn-first"));
    host.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn graceful_shutdown_drains_an_admitted_turn_after_reader_disconnect() -> Test {
    let dir = tempfile::tempdir()?;
    let (endpoint, peer) = super::server_after(full_body(), Duration::from_millis(150));
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let subscription = host.subscribe(cursor(0)).await.expect("subscribe");
    drop(host.start(ask("drain")).await.expect("admitted"));
    host.shutdown().await?;
    tokio::task::spawn_blocking(move || peer.join().expect("peer finished")).await?;
    let events = collect(subscription).await;
    assert_eq!(events.len(), 4);
    assert!(matches!(
        events[3].payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    let turns = History::read_only(dir.path())?.page("对话", None, 1)?;
    assert_eq!(turns[0].ask_state, Some(AskState::Answered));
    assert_eq!(turns[0].assistant_text, "你好");
    Ok(())
}

#[tokio::test]
async fn rate_limit_wait_is_woken_by_cancel_or_the_original_deadline() -> Test {
    for cancel in [true, false] {
        let dir = tempfile::tempdir()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let mut route = config(format!("http://{}/stream", listener.local_addr()?));
        if !cancel {
            // Longer than a 429's default cooldown, shorter than the capped hint.
            route.timeout = Duration::from_millis(1600);
        }
        let host = ByokAskBackend::open(dir.path(), "对话", route).await?;
        let (ready, response) = tokio::sync::oneshot::channel();
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("first attempt");
            read_request(&mut socket);
            let hint = if cancel {
                "86400"
            } else {
                "Thu, 31 Dec 2099 00:00:00 GMT"
            };
            write!(socket, "HTTP/1.1 429 Too Many Requests\r\nRetry-After: {hint}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("limited");
            drop(socket);
            ready.send(listener).expect("waiting client");
        });
        let stream = host.start(ask("limited")).await.expect("start");
        let listener = timeout(EVENT_WAIT, response).await??;
        peer.join().expect("provider");
        tokio::time::sleep(Duration::from_millis(80)).await;
        if cancel {
            host.control(BackendControl::Cancel {
                task_id: "limited".into(),
            })
            .await
            .expect("cancel");
        }
        let limit_ms = if cancel { 750 } else { 2500 };
        let events = timeout(Duration::from_millis(limit_ms), collect(stream)).await?;
        host.shutdown().await?;
        listener.set_nonblocking(true)?;
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
        let db = History::read_only(dir.path())?;
        let turn = db.page("对话", None, 1)?.remove(0);
        assert!(turn.assistant_text.is_empty());
        if cancel {
            assert_eq!(turn.ask_state, Some(AskState::Cancelled));
            assert!(matches!(
                events.last().map(|e| &e.payload),
                Some(Payload::TaskStateChanged {
                    state: TaskState::Cancelled
                })
            ));
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e.payload, Payload::Error { .. }))
            );
        } else {
            assert_eq!(turn.ask_state, Some(AskState::TimedOut));
        }
    }
    Ok(())
}

#[tokio::test]
async fn explicit_shutdown_cancels_stalled_requests_and_replays_one_terminal() -> Test {
    use std::io::{ErrorKind, Read};

    for partial in [false, true] {
        let dir = tempfile::tempdir()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/stream", listener.local_addr()?);
        let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint.clone())).await?;
        let (ready, started) = tokio::sync::oneshot::channel();
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept");
            socket
                .set_read_timeout(Some(Duration::from_secs(7)))
                .expect("read deadline");
            read_request(&mut socket);
            if partial {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n").expect("first delta");
            }
            ready.send(()).expect("client waiting");
            match socket.read(&mut [0; 1]) {
                Ok(0) => (),
                Err(error) => assert!(matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                )),
                Ok(_) => panic!("unexpected second request"),
            }
        });
        let mut stream = host.start(ask("stop")).await.expect("start");
        timeout(Duration::from_secs(3), started).await??;
        let mut events = vec![next(&mut stream).await];
        if partial {
            let delta = next(&mut stream).await;
            assert!(matches!(&delta.payload, Payload::TextDelta { text } if text == "partial"));
            events.push(delta);
        }
        timeout(Duration::from_secs(2), host.cancel_and_shutdown()).await??;
        tokio::task::spawn_blocking(move || peer.join().expect("peer closed")).await?;
        let terminal = next(&mut stream).await;
        assert!(matches!(
            terminal.payload,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        ));
        events.push(terminal);
        assert!(collect(stream).await.is_empty());

        let reopened = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
        let replay = reopened.subscribe(cursor(0)).await.expect("replay");
        reopened.cancel_and_shutdown().await?;
        assert_eq!(collect(replay).await, events);
        let db = History::read_only(dir.path())?;
        let turns = db.page("对话", None, 2)?;
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].ask_state, Some(AskState::Cancelled));
        assert!(turns[0].assistant_text.is_empty());
        assert_eq!(
            db.usage_totals(UsageScope::Session("对话"))?.request_count,
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn only_active_task_can_cancel_and_a_later_turn_has_a_fresh_stream() -> Test {
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let endpoint = format!("http://{}/stream", listener.local_addr()?);
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("first");
        read_request(&mut socket);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n").expect("first delta");
        let (mut socket, _) = listener.accept().expect("second");
        read_request(&mut socket);
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .expect("response");
        socket.write_all(&full_body()).expect("second body");
    });
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let mut stream = host.start(ask("one")).await.expect("start");
    assert!(matches!(
        next(&mut stream).await.payload,
        Payload::TaskStateChanged {
            state: TaskState::Running
        }
    ));
    assert!(matches!(
        next(&mut stream).await.payload,
        Payload::TextDelta { .. }
    ));
    assert!(matches!(
        host.start(ask("two")).await,
        Err(BackendError::Unavailable { .. })
    ));
    let cancel = |id: &str| BackendControl::Cancel { task_id: id.into() };
    assert!(matches!(
        host.control(cancel("two")).await,
        Err(BackendError::Rejected { .. })
    ));
    host.control(cancel("one")).await.expect("cancel first");
    assert!(matches!(
        next(&mut stream).await.payload,
        Payload::TaskStateChanged {
            state: TaskState::Cancelled
        }
    ));
    assert!(matches!(
        host.control(cancel("one")).await,
        Err(BackendError::Rejected { .. })
    ));
    let second = collect(host.start(ask("two")).await.expect("next turn")).await;
    assert!(collect(stream).await.is_empty());
    assert_eq!(second[0].sequence, WireU64(4));
    assert_eq!(second.len(), 4);
    assert!(matches!(
        second[3].payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    host.shutdown().await?;
    worker.join().expect("server");
    let turns = History::read_only(dir.path())?.page("对话", None, 2)?;
    assert_eq!(turns[0].ask_state, Some(AskState::Answered));
    assert_eq!(turns[1].ask_state, Some(AskState::Cancelled));
    assert!(turns[1].assistant_text.is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_terminal_commit_interrupts_owner_without_a_false_completion() -> Test {
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) = server(full_body());
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let path = dir.path().join("history.sqlite3");
    tokio::task::spawn_blocking(move || {
        rusqlite::Connection::open(path)?.execute_batch(
            "CREATE TRIGGER block_success BEFORE INSERT ON session_events
         WHEN json_extract(NEW.payload_json, '$.state') = 'Completed'
         BEGIN SELECT RAISE(ABORT,'publication unavailable'); END;",
        )
    })
    .await??;
    let events = collect(host.start(ask("t")).await.expect("admitted")).await;
    assert!(matches!(
        host.shutdown().await,
        Err(ExecutionError::History(_))
    ));
    worker.join().expect("server");
    assert_eq!(events.len(), 5);
    assert!(matches!(&events[3].payload, Payload::Error { code, .. } if code == "ask_interrupted"));
    assert!(matches!(
        events[4].payload,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    ));
    let db = History::read_only(dir.path())?;
    assert_eq!(db.events_after("对话", 0, 10)?, events);
    let turn = db.page("对话", None, 1)?.remove(0);
    assert_eq!(turn.ask_state, Some(AskState::Interrupted));
    assert!(turn.assistant_text.is_empty());
    assert_eq!(
        db.usage_totals(UsageScope::Session("对话"))?.output_tokens,
        Some(4)
    );
    Ok(())
}

#[tokio::test]
async fn failed_recovery_surfaces_a_stream_error_and_reopen_finishes_only_the_interruption() -> Test
{
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) = server(full_body());
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint.clone())).await?;
    let path = dir.path().join("history.sqlite3");
    tokio::task::spawn_blocking(move || {
        rusqlite::Connection::open(path)?.execute_batch(
            "CREATE TRIGGER block_outcomes BEFORE UPDATE OF state ON ask_requests
         BEGIN SELECT RAISE(ABORT,'outcomes unavailable'); END;",
        )
    })
    .await??;
    let mut stream = host.start(ask("t")).await.expect("admitted");
    assert!(matches!(
        host.shutdown().await,
        Err(ExecutionError::WorkerRecovery(_))
    ));
    worker.join().expect("server");
    for sequence in 1..=3 {
        assert_eq!(next(&mut stream).await.sequence, WireU64(sequence));
    }
    assert!(matches!(
        timeout(Duration::from_secs(2), stream.next()).await?,
        Some(Err(BackendError::Unavailable { .. }))
    ));
    let path = dir.path().join("history.sqlite3");
    tokio::task::spawn_blocking(move || {
        rusqlite::Connection::open(path)?.execute_batch("DROP TRIGGER block_outcomes;")
    })
    .await??;
    let host = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let replay = host.subscribe(cursor(3)).await.expect("reconnect");
    assert!(matches!(
        host.start(ask("t")).await,
        Err(BackendError::Rejected { .. })
    ));
    host.shutdown().await?;
    let events = collect(replay).await;
    assert_eq!(events.len(), 2);
    assert!(matches!(&events[0].payload, Payload::Error { code, .. } if code == "ask_interrupted"));
    assert!(matches!(
        events[1].payload,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    ));
    Ok(())
}

fn pricing() -> flint_daemon::byok::AskPricing {
    pricing_for("model")
}

fn pricing_for(model: &str) -> flint_daemon::byok::AskPricing {
    use flint_core::{CostConversion, EffectivePrice, PriceBook, PricePriority, PriceSnapshot};
    let entry = |priority, effective_from_ms, rate: &str| EffectivePrice {
        provider: "fixture".into(),
        model: model.into(),
        priority,
        effective_from_ms,
        effective_until_ms: None,
        prices: PriceSnapshot {
            source: if priority == PricePriority::UserOverride {
                "user"
            } else {
                "community"
            }
            .into(),
            version: "edition".into(),
            input_tier: None,
            effective_from_ms: None,
            currency: "USD".into(),
            input_price: Some(rate.into()),
            output_price: Some("4".into()),
            cache_read_price: Some("0.5".into()),
            cache_write_price: Some("1".into()),
        },
    };
    flint_daemon::byok::AskPricing {
        book: PriceBook::new(vec![
            entry(PricePriority::Community, 20, "3"),
            entry(PricePriority::UserOverride, 10, "2"),
        ])
        .expect("prices"),
        conversion: CostConversion {
            display_currency: "CNY".into(),
            exchange_rate: "7".into(),
            multiplier: "1.5".into(),
        },
    }
}

#[tokio::test]
async fn one_frozen_quote_prices_normalized_cumulative_usage_and_replay_never_rebills() -> Test {
    use flint_protocol::Confidence;
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) = server(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":3,\"cache_creation_input_tokens\":2}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"分析\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"回答\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ).as_bytes().to_vec());
    let mut route = config(endpoint.clone());
    route.format = ProviderFormat::Anthropic;
    route.pricing = Some(pricing());
    route.context_limit = Some(8192);
    let host = ByokAskBackend::open(dir.path(), "对话", route).await?;
    let events = collect(host.start(ask("priced")).await.expect("start")).await;
    worker.join().expect("server");
    host.shutdown().await?;
    assert_eq!(events.len(), 6);
    let Payload::UsageUpdated { usage: initial } = &events[1].payload else {
        panic!("missing partial usage")
    };
    let partial = initial.cost.as_ref().expect("initial price");
    assert_eq!(initial.context_limit, Some(8192));
    assert_eq!(initial.context_used, Some(15));
    assert_eq!(partial.price_effective_from_ms, Some(WireU64(10)));
    assert_eq!(partial.source, "user");
    assert_eq!(partial.confidence, Confidence::Unknown);
    assert_eq!(partial.display_cost, None);
    assert!(matches!(&events[2].payload, Payload::ThinkingDelta { text } if text == "分析"));
    let Payload::UsageUpdated { usage } = &events[4].payload else {
        panic!("missing cumulative usage")
    };
    let cost = usage.cost.as_ref().expect("priced snapshot");
    assert_eq!(cost.confidence, Confidence::Estimated);
    assert_eq!(cost.original_cost.as_deref(), Some("0.0000395"));
    assert_eq!(cost.display_cost.as_deref(), Some("0.00041475"));
    let reopened = ByokAskBackend::open(dir.path(), "对话", config(endpoint)).await?;
    let replay = reopened
        .subscribe(cursor(0))
        .await
        .expect("replay without price book");
    reopened.shutdown().await?;
    assert_eq!(collect(replay).await, events);
    let db = History::read_only(dir.path())?;
    let ledger = db.usage_page(UsageScope::Session("对话"), None, 5)?;
    assert_eq!(ledger.len(), 1);
    assert_eq!(&ledger[0].usage, &**usage);
    assert_eq!(db.page("对话", None, 1)?[0].assistant_text, "回答");
    Ok(())
}

#[tokio::test]
async fn invalid_conversion_is_rejected_before_dispatch_and_absent_usage_is_never_zero() -> Test {
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) =
        server(b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_vec());
    let mut bad = config(endpoint.clone());
    let mut invalid = pricing();
    invalid.conversion.exchange_rate = "0".into();
    bad.pricing = Some(invalid);
    let host = ByokAskBackend::open(dir.path(), "对话", bad).await?;
    assert!(matches!(
        host.start(ask("priced")).await,
        Err(BackendError::Rejected { .. })
    ));
    host.shutdown().await?;
    let mut route = config(endpoint);
    route.pricing = Some(pricing());
    let host = ByokAskBackend::open(dir.path(), "对话", route).await?;
    let events = collect(host.start(ask("priced")).await.expect("start")).await;
    worker.join().expect("server");
    host.shutdown().await?;
    assert!(matches!(
        events.last().map(|e| &e.payload),
        Some(Payload::TaskStateChanged {
            state: TaskState::Failed
        })
    ));
    let db = History::read_only(dir.path())?;
    let ledger = db.usage_page(UsageScope::Session("对话"), None, 5)?;
    assert_eq!(ledger.len(), 1);
    let usage = &ledger[0].usage;
    assert_eq!(usage.output_tokens, None);
    let cost = usage.cost.as_ref().expect("quote bound before dispatch");
    assert_eq!(cost.source, "user");
    assert_eq!(cost.price_version, "edition");
    assert_eq!(cost.original_cost, None);
    assert_eq!(cost.display_cost, None);
    assert!(db.page("对话", None, 1)?[0].assistant_text.is_empty());
    Ok(())
}

#[tokio::test]
async fn conversion_overflow_keeps_measured_tokens_but_never_publishes_a_cost_or_answer() -> Test {
    let dir = tempfile::tempdir()?;
    let (endpoint, worker) = server(concat!(
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"input_tokens\":10000000,\"output_tokens\":0,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ).as_bytes().to_vec());
    let mut route = config(endpoint);
    route.format = ProviderFormat::Anthropic;
    let mut rates = pricing();
    rates.conversion.exchange_rate = format!("1{}", "0".repeat(28));
    route.pricing = Some(rates);
    let host = ByokAskBackend::open(dir.path(), "对话", route).await?;
    let events = collect(host.start(ask("overflow")).await.expect("start")).await;
    worker.join().expect("server");
    assert!(matches!(
        host.shutdown().await,
        Err(ExecutionError::Accounting(
            flint_core::AccountingError::ArithmeticOverflow
        ))
    ));
    assert!(matches!(
        events.last().map(|e| &e.payload),
        Some(Payload::TaskStateChanged {
            state: TaskState::Failed
        })
    ));
    let db = History::read_only(dir.path())?;
    let turn = db.page("对话", None, 1)?.remove(0);
    assert_eq!(turn.ask_state, Some(AskState::Failed));
    assert!(turn.assistant_text.is_empty());
    let usage = db
        .usage_page(UsageScope::Session("对话"), None, 1)?
        .remove(0)
        .usage;
    assert_eq!(usage.input_tokens, Some(10_000_000));
    assert_eq!(usage.output_tokens, Some(0));
    assert!(
        matches!(&events[2].payload, Payload::UsageUpdated { usage: snapshot } if **snapshot == usage)
    );
    let cost = usage.cost.expect("initial quote");
    assert_eq!(cost.original_cost, None);
    assert_eq!(cost.display_cost, None);
    Ok(())
}
