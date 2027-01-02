use flint_daemon::{
    LocalHistoryClient, LocalHistoryEndpoint, LocalHistoryServer, LocalIpcError, SessionHistory,
};
use flint_protocol::{ArtifactKind, BackendError, HistoryBody, HistoryPage, HistoryQuery};
use flint_storage::{Artifact, History, StoredText};
use interprocess::{
    ConnectWaitMode,
    local_socket::{ConnectOptions, GenericFilePath, Stream as RawStream, ToFsName},
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

#[cfg(unix)]
#[test]
fn restart_preserves_live_foreign_and_replaced_endpoints() -> Test {
    use std::{
        fs,
        os::unix::{
            fs::{PermissionsExt, symlink},
            net::UnixListener,
        },
    };
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let directory = temp.path().join("ipc");
    let _private = private_fs::PrivateDir::ensure(&directory)?;
    let bind = || LocalHistoryServer::bind(temp.path(), "会话", &directory);
    let path = directory.join("history.sock");
    fs::write(&path, b"keep")?;
    assert!(bind().is_err());
    assert_eq!(fs::read(&path)?, b"keep");
    fs::rename(&path, directory.join("original"))?;
    symlink("original", &path)?;
    assert!(bind().is_err());
    assert!(path.is_symlink());
    fs::remove_file(&path)?;
    let foreign = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    assert!(bind().is_err());
    assert!(path.exists());
    drop(foreign);
    fs::remove_file(&path)?;
    let server = bind()?;
    fs::rename(&path, directory.join("retired"))?;
    let _replacement = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    assert!(server.shutdown().is_err());
    assert!(path.exists());
    Ok(())
}

#[test]
fn admitted_subscriptions_and_history_pages_do_not_evict_each_other() -> Test {
    use flint_protocol::{EventPage, SessionCursor, Subscribe, Usage, WireU64};
    use std::sync::{Arc, Barrier};

    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    let usage: Usage = serde_json::from_value(serde_json::json!({
        "provider":"fixture", "model":"model", "request_id":"r", "role":"Planner", "confidence":"Unknown"
    }))?;
    let _writer = db.start_streamed_ask("会话", "task", "turn", "问题", &usage, 1)?;
    let server = LocalHistoryServer::bind(root.path(), "会话", &root.path().join("ipc"))?;
    let subscribe = serde_json::to_vec(&Subscribe {
        cursor: SessionCursor {
            session_id: "会话".into(),
            after: None,
        },
    })?;
    let history = request("会话", None, 50);
    let mut clients = Vec::new();
    for _ in 0..8 {
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        client.query(&history)?;
        clients.push(client);
    }
    let start = Arc::new(Barrier::new(clients.len()));
    thread::scope(|scope| {
        for (index, mut client) in clients.into_iter().enumerate() {
            let start = Arc::clone(&start);
            let (subscribe, history) = (&subscribe, &history);
            scope.spawn(move || {
                start.wait();
                for round in 0..32 {
                    if (round + index) % 2 == 0 {
                        let response = client.query(subscribe).expect("admitted subscription");
                        let page: EventPage = serde_json::from_slice(&response).expect("events");
                        assert_eq!(page.head, WireU64(1));
                        assert_eq!(page.events.len(), 1);
                    } else {
                        let response = client.query(history).expect("admitted history query");
                        let page: HistoryPage = serde_json::from_slice(&response).expect("turns");
                        assert_eq!(page.turns.len(), 1);
                        assert_eq!(page.turns[0].user_text, "问题");
                    }
                }
            });
        }
    });
    server.shutdown()?;
    Ok(())
}

#[test]
fn subscription_wakes_on_commit_and_resumes_from_the_consumed_sequence() -> Test {
    use flint_protocol::{
        EventPage, EventQuery, Payload, SessionCursor, Subscribe, Usage, WireU64,
    };
    use flint_storage::AskOutcome;

    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    let server = LocalHistoryServer::bind(root.path(), "会话", &root.path().join("ipc"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let subscribe = |after| {
        serde_json::to_vec(&Subscribe {
            cursor: SessionCursor {
                session_id: "会话".into(),
                after,
            },
        })
    };
    let first = subscribe(None)?;
    let waiting = thread::spawn(move || client.query(&first));
    thread::sleep(Duration::from_millis(80));
    let mut reader = LocalHistoryClient::connect(server.endpoint())?;
    let page: HistoryPage = serde_json::from_slice(&reader.query(&request("会话", None, 50))?)?;
    assert!(page.turns.is_empty());
    assert!(!waiting.is_finished());
    let usage: Usage = serde_json::from_value(serde_json::json!({
        "provider":"fixture", "model":"model", "request_id":"r", "role":"Planner", "confidence":"Unknown"
    }))?;
    let mut writer = db.start_streamed_ask("会话", "task", "turn", "问题", &usage, 1)?;
    let response: EventPage =
        serde_json::from_slice(&waiting.join().expect("subscription reader")?)?;
    assert_eq!(response.head, WireU64(1));
    assert_eq!(response.events.len(), 1);
    assert_eq!(response.events[0].sequence, WireU64(1));
    for _ in 0..66 {
        writer.record_delta(&Payload::TextDelta { text: "字".into() })?;
    }
    let reported = Usage {
        output_tokens: Some(66),
        confidence: flint_protocol::Confidence::Reported,
        ..usage.clone()
    };
    writer.record_usage(&reported)?;
    writer.finish(AskOutcome::Answered(&"字".repeat(66)), 2)?;
    let resumed: EventPage =
        serde_json::from_slice(&reader.query(&subscribe(Some(response.head))?)?)?;
    assert_eq!(resumed.events.len(), 32);
    assert_eq!(resumed.head, WireU64(69));
    let mut received = resumed.events;
    while received.last().expect("event").sequence != resumed.head {
        let replay = EventQuery {
            session_id: "会话".into(),
            after: received.last().expect("event").sequence,
            limit: 32,
        };
        let next: EventPage =
            serde_json::from_slice(&reader.query(&serde_json::to_vec(&replay)?)?)?;
        assert!(!next.events.is_empty());
        received.extend(next.events);
        assert!(received.len() <= 68);
    }
    assert_eq!(received, db.events_after("会话", 1, 100)?);
    assert!(matches!(&received[66].payload, Payload::UsageUpdated {usage} if **usage == reported));
    assert!(matches!(
        received[67].payload,
        Payload::TaskStateChanged {
            state: flint_protocol::TaskState::Completed
        }
    ));
    assert!(matches!(
        reader.query(&subscribe(Some(WireU64(70)))?),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    server.shutdown()?;
    Ok(())
}

fn seed(store: &Path) -> Test {
    let mut db = History::open(store)?;
    let external = db.blobs().put_text([Ok("大".repeat(2048))])?;
    let StoredText::External { .. } = &external else {
        panic!("expected external artifact");
    };
    let batch = db.begin()?;
    for (number, user, assistant) in [
        (1, "问题一", "回答一"),
        (2, "问题二", "回答二"),
        (3, "问题三", "回答三"),
    ] {
        batch.add_turn("会话", number, user, assistant)?;
    }
    batch.add_artifact(
        "会话",
        3,
        &Artifact {
            call_id: "diff-a".into(),
            kind: ArtifactKind::Diff,
            body: external,
        },
    )?;
    batch.commit()?;
    drop(db);
    Ok(())
}

fn request(session: &str, before: Option<u32>, limit: u32) -> Vec<u8> {
    serde_json::to_vec(&HistoryQuery {
        session_id: session.into(),
        before,
        limit,
    })
    .expect("history query")
}

fn raw_stream(endpoint: &LocalHistoryEndpoint) -> io::Result<RawStream> {
    let name = endpoint.path().to_fs_name::<GenericFilePath>()?;
    ConnectOptions::new()
        .name(name)
        .wait_mode(ConnectWaitMode::Timeout(Duration::from_secs(5)))
        .connect_sync()
}

#[cfg(windows)]
fn assert_current_user_only_pipe_dacl(endpoint: &LocalHistoryEndpoint) -> Test {
    use interprocess::local_socket::Stream as LocalStream;
    use std::os::windows::io::AsHandle;
    use windows_permissions::{
        constants::{AccessRights, AceFlags, AceType, SeObjectType, SecurityInformation},
        utilities::current_process_sid,
        wrappers::{
            ConvertSecurityDescriptorToStringSecurityDescriptor, ConvertSidToStringSid,
            GetSecurityInfo,
        },
    };

    let raw = raw_stream(endpoint)?;
    let LocalStream::NamedPipe(pipe) = &raw;
    let pipe_handle = pipe.as_handle();
    let security = GetSecurityInfo(
        &pipe_handle,
        SeObjectType::SE_KERNEL_OBJECT,
        SecurityInformation::Owner | SecurityInformation::Dacl,
    )?;
    let current_sid = current_process_sid()?;
    let current = ConvertSidToStringSid(&current_sid)?
        .to_string_lossy()
        .into_owned();
    let sddl = ConvertSecurityDescriptorToStringSecurityDescriptor(
        &security,
        SecurityInformation::Owner | SecurityInformation::Dacl,
    )?
    .to_string_lossy()
    .into_owned();
    let owner = security.owner().ok_or("named pipe has no owner")?;
    assert_eq!(
        ConvertSidToStringSid(owner)?.to_string_lossy(),
        current,
        "unexpected named pipe owner: {sddl}"
    );
    assert!(
        sddl.contains("D:P"),
        "named pipe DACL is not protected: {sddl}"
    );
    let dacl = security.dacl().ok_or("named pipe has no DACL")?;
    assert_eq!(dacl.len(), 1, "unexpected named pipe ACE count: {sddl}");
    let ace = dacl.get_ace(0).ok_or("named pipe DACL has no ACE")?;
    assert_eq!(ace.ace_type(), AceType::ACCESS_ALLOWED_ACE_TYPE);
    assert_eq!(ace.flags(), AceFlags::empty());
    let sid = ace.sid().ok_or("named pipe ACE has no SID")?;
    assert_eq!(ConvertSidToStringSid(sid)?.to_string_lossy(), current);
    assert!(ace.mask().contains(AccessRights::FileAllAccess));
    Ok(())
}

#[test]
fn local_ipc_is_private_paged_and_reuses_one_connection() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let ipc_dir = temp.path().join("h");
    let server = LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir)?;
    // PrivateDir::open verifies the protected user-only DACL on Windows and 0700 on Unix.
    let _private = private_fs::PrivateDir::open(&ipc_dir)?;
    assert_eq!(
        server.endpoint(),
        &LocalHistoryEndpoint::for_directory(&ipc_dir)?
    );
    #[cfg(windows)]
    {
        assert!(server.endpoint().path().starts_with(r"\\.\pipe\"));
        assert_current_user_only_pipe_dacl(server.endpoint())?;
    }
    let endpoint = server.endpoint().clone();
    let mut client = LocalHistoryClient::connect(&endpoint)?;
    let first: HistoryPage = serde_json::from_slice(&client.query(&request("会话", None, 2))?)?;
    assert_eq!(first.session_id, "会话");
    assert_eq!(first.next_before, Some(2));
    assert_eq!(first.turns.len(), 2);
    assert_eq!((first.turns[0].number, first.turns[1].number), (3, 2));
    assert_eq!(first.turns[0].user_text, "问题三");
    assert_eq!(first.turns[0].assistant_text, "回答三");
    assert!(
        matches!(&first.turns[0].artifacts[0].body, HistoryBody::External { blob } if blob.bytes.0 == 6144)
    );
    let second: HistoryPage =
        serde_json::from_slice(&client.query(&request("会话", first.next_before, 2))?)?;
    assert_eq!(second.next_before, None);
    assert_eq!(second.turns.len(), 1);
    assert_eq!(second.turns[0].number, 1);
    assert_eq!(second.turns[0].assistant_text, "回答一");
    assert!(matches!(
        client.query(&request("其他", None, 1)),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    let extra = serde_json::to_vec(&serde_json::json!({
        "session_id": "会话", "before": null, "limit": 1, "path": "elsewhere"
    }))?;
    assert!(matches!(
        client.query(&extra),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    assert!(matches!(
        client.query(&vec![b' '; 1025]),
        Err(LocalIpcError::FrameTooLarge)
    ));
    let started = Instant::now();
    server.shutdown()?;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown waited for the idle client timeout"
    );
    #[cfg(unix)]
    assert!(!ipc_dir.join("history.sock").exists());
    let _private = private_fs::PrivateDir::open(&ipc_dir)?;
    assert!(LocalHistoryClient::connect(&endpoint).is_err());
    Ok(())
}

#[test]
fn escaped_page_exceeding_frame_budget_allows_retry_on_same_connection() -> Test {
    let temp = tempfile::tempdir()?;
    let mut db = History::open(temp.path())?;
    let batch = db.begin()?;
    // Each control byte expands to six JSON bytes, well beyond the frame limit.
    batch.add_turn("会话", 1, "旧问题", &"\u{1}".repeat(3 * 1024 * 1024))?;
    batch.add_turn("会话", 2, "新问题", "新回答")?;
    batch.commit()?;
    drop(db);

    let large = request("会话", None, 2);
    let history = SessionHistory::bind(temp.path(), "会话")?;
    let encoded = history.query_blocking(&large).expect("in-process page");
    assert!(encoded.len() > 16 * 1024 * 1024);
    drop(encoded);
    history.shutdown_blocking()?;

    let server = LocalHistoryServer::bind(temp.path(), "会话", &temp.path().join("h"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(matches!(
        client.query(&large),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    let page: HistoryPage = serde_json::from_slice(&client.query(&request("会话", None, 1))?)?;
    assert_eq!(page.turns.len(), 1);
    assert_eq!(page.turns[0].assistant_text, "新回答");
    assert_eq!(page.next_before, Some(2));
    server.shutdown()?;
    Ok(())
}

#[test]
fn local_ipc_rejects_bad_frames_duplicate_bind_and_keeps_serving() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let ipc_dir = temp.path().join("h");
    let server = LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir)?;
    assert!(matches!(
        LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir),
        Err(LocalIpcError::Io(_))
    ));
    let mut raw = raw_stream(server.endpoint())?;
    raw.write_all(&1025_u32.to_be_bytes())?;
    let mut header = [0_u8; 4];
    raw.read_exact(&mut header)?;
    let mut payload = vec![0_u8; u32::from_be_bytes(header) as usize];
    raw.read_exact(&mut payload)?;
    assert_eq!(payload.first(), Some(&1));
    let error: BackendError = serde_json::from_slice(&payload[1..])?;
    assert!(matches!(error, BackendError::Rejected { .. }));
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let page: HistoryPage = serde_json::from_slice(&client.query(&request("会话", None, 1))?)?;
    assert_eq!(page.turns[0].number, 3);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn local_ipc_bounds_active_connections_and_recovers_a_slot() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let ipc_dir = temp.path().join("h");
    let server = LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir)?;
    let endpoint = server.endpoint().clone();
    let mut clients = Vec::new();
    for _ in 0..8 {
        let mut client = LocalHistoryClient::connect(&endpoint)?;
        let page: HistoryPage = serde_json::from_slice(&client.query(&request("会话", None, 1))?)?;
        assert_eq!(page.turns.len(), 1);
        clients.push(client);
    }
    let mut overflow = LocalHistoryClient::connect(&endpoint)?;
    assert!(overflow.query(&request("会话", None, 1)).is_err());
    drop(overflow);
    drop(clients.pop());
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut client = LocalHistoryClient::connect(&endpoint)?;
        if let Ok(page) = client.query(&request("会话", None, 1)) {
            let page: HistoryPage = serde_json::from_slice(&page)?;
            assert_eq!(page.turns[0].number, 3);
            clients.push(client);
            break;
        }
        if Instant::now() >= deadline {
            return Err("a freed connection slot was not reusable".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    drop(clients);
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn shutdown_retires_the_listener_with_an_unread_reply() -> Test {
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let ipc_dir = temp.path().join("h");
    let server = LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir)?;
    let endpoint = server.endpoint().clone();
    // Use a synchronous handle so dropping the client doesn't schedule a
    // second background flush while the server is retiring its last reply.
    let open_pipe = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint.path())
    };
    let mut raw = open_pipe()?;
    let query = request("会话", None, 1);
    raw.write_all(&(query.len() as u32).to_be_bytes())?;
    raw.write_all(&query)?;
    // Wait for a successful response, leaving its JSON body in the pipe.
    let mut header = [0; 4];
    raw.read_exact(&mut header)?;
    assert!(u32::from_be_bytes(header) > 1);
    let mut status = [0xff];
    raw.read_exact(&mut status)?;
    assert_eq!(status, [0]);
    let started = Instant::now();
    server.shutdown()?;
    assert!(started.elapsed() < Duration::from_secs(2));
    // Probe immediately, without the client runtime or a wait for availability.
    open_pipe().expect_err("listener accepted a connection after shutdown");
    // A busy pipe can still exist while this client holds the last reply.
    // Bound the test independently of the client's five-second native wait.
    let (tx, rx) = mpsc::sync_channel(1);
    let probe_endpoint = endpoint.clone();
    let probe =
        thread::spawn(move || tx.send(LocalHistoryClient::connect(&probe_endpoint).is_err()));
    assert!(rx.recv_timeout(Duration::from_secs(7))?);
    probe.join().expect("connection probe")?;
    let mut body = vec![0; u32::from_be_bytes(header) as usize - 1];
    raw.read_exact(&mut body)?;
    let page: HistoryPage = serde_json::from_slice(&body)?;
    assert_eq!(page.turns[0].number, 3);
    drop(raw);
    // The server's linger worker can still be releasing the drained pipe.
    // Wait for the name to disappear before attempting an exclusive bind.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let error = open_pipe().expect_err("retired listener accepted a connection");
        if error.kind() == io::ErrorKind::NotFound {
            break;
        }
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) || Instant::now() >= deadline {
            return Err(error.into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    let restarted = LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir)?;
    let mut client = LocalHistoryClient::connect(restarted.endpoint())?;
    assert_eq!(client.query(&query)?, body);
    restarted.shutdown()?;
    Ok(())
}

#[test]
fn shutdown_cancels_a_partial_frame_without_waiting_for_its_timeout() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let ipc_dir = temp.path().join("h");
    let server = LocalHistoryServer::bind(temp.path(), "会话", &ipc_dir)?;
    let mut raw = raw_stream(server.endpoint())?;
    raw.write_all(&[0, 0, 0, 16, b'{'])?;
    raw.flush()?;
    let started = Instant::now();
    server.shutdown()?;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown waited for the partial-frame timeout"
    );
    drop(raw);
    Ok(())
}

#[test]
fn blocking_query_preserves_validation_budget_and_clean_shutdown() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let service = SessionHistory::bind(temp.path(), "会话")?;
    let response = service
        .query_blocking(&request("会话", None, 2))
        .expect("blocking query");
    let page: HistoryPage = serde_json::from_slice(&response)?;
    assert_eq!(page.turns.len(), 2);
    assert!(matches!(
        service.query_blocking(&request("其他", None, 1)),
        Err(BackendError::Rejected { .. })
    ));
    service.shutdown_blocking()?;
    Ok(())
}

#[test]
fn daemon_process_serves_history_and_shuts_down_on_stdin_close() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let ipc_dir = temp.path().join("h");
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint-daemon"))
        .arg("history-ipc-serve")
        .arg(temp.path())
        .arg("会话")
        .arg(&ipc_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("daemon stdout missing")?;
    let (ready_tx, ready_rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = ready_tx.send(result);
    });
    let ready = match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(line)) => line,
        _ => {
            let _ = child.kill();
            let output = child.wait_with_output()?;
            return Err(io::Error::other(format!(
                "daemon did not become ready: {}",
                String::from_utf8_lossy(&output.stderr)
            ))
            .into());
        }
    };
    reader.join().map_err(|_| "ready reader panicked")?;
    if ready.trim() != "ready" {
        let _ = child.kill();
        let output = child.wait_with_output()?;
        return Err(io::Error::other(format!(
            "unexpected ready line {ready:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    let endpoint = LocalHistoryEndpoint::for_directory(&ipc_dir)?;
    let mut client = LocalHistoryClient::connect(&endpoint)?;
    let page: HistoryPage = serde_json::from_slice(&client.query(&request("会话", None, 2))?)?;
    assert_eq!(page.turns.len(), 2);
    assert_eq!(page.turns[0].number, 3);
    assert_eq!(page.next_before, Some(2));
    let mut stdin = child.stdin.take().ok_or("daemon stdin missing")?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("daemon did not stop after stdin closed".into());
        }
        thread::sleep(Duration::from_millis(50));
    };
    drop(client);
    if !status.success() {
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            pipe.read_to_string(&mut stderr)?;
        }
        return Err(io::Error::other(format!("daemon exited with {status}: {stderr}")).into());
    }
    #[cfg(unix)]
    assert!(!ipc_dir.join("history.sock").exists());
    assert!(LocalHistoryClient::connect(&endpoint).is_err());
    Ok(())
}
