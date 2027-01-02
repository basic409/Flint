use super::*;

pub(super) const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mNgYGAAAAAEAAHI6uv5AAAAAElFTkSuQmCC";

pub(super) fn upload(id: &str, off: u32, total: u32, chunk: &str) -> Command {
    Command::UploadImage {
        session_id: "chat-1".into(),
        turn_id: "turn".into(),
        image_id: id.into(),
        mime_type: "image/png".into(),
        offset: off,
        total_bytes: total,
        data_base64: chunk.into(),
    }
}

fn ask(chat: &str, turn: &str, ids: &[&str]) -> Command {
    Command::SendWithImages {
        session_id: chat.into(),
        turn_id: turn.into(),
        mode: None,
        role: ModelRole::Executor,
        prompt: "分析图像".into(),
        image_ids: ids.iter().map(|id| id.to_string()).collect(),
    }
}

#[test]
fn chunked_vision_is_turn_bound_persisted_and_searchable_over_ipc() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    for _ in 0..2 {
        client.command(&Command::Create { workspace_id: None })?;
    }
    client.command(&route(Some(reference("p", "local"))))?;
    client.command(&Command::SelectPlanner {
        session_id: "chat-1".into(),
        enabled: true,
    })?;
    let bytes = flint_core::decode_image_chunk(PNG)?;
    let len = bytes.len() as u32;
    let hash = blake3::hash(&bytes);
    let rejected = |client: &mut LocalHistoryClient, command| {
        assert!(matches!(
            client.command(&command),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    };
    rejected(&mut client, upload("a", 0, 10 * 1024 * 1024 + 1, PNG));
    rejected(&mut client, upload("a", 0, len, "bad!"));
    rejected(&mut client, upload("a", 3, len, &PNG[4..]));
    assert!(matches!(
        client.command(&upload("a", 0, len, &PNG[..4]))?,
        Reply::ImageProgress { next_offset: 3 }
    ));
    rejected(&mut client, upload("a", 0, len, &PNG[..4]));
    rejected(&mut client, ask("chat-1", "turn", &["a"]));
    client.command(&upload("a", 3, len, &PNG[4..]))?;
    rejected(&mut client, ask("chat-2", "turn", &["a"]));
    rejected(&mut client, ask("chat-1", "other", &["a"]));
    rejected(&mut client, ask("chat-1", "turn", &["a", "a"]));
    for id in ["b", "c", "d"] {
        client.command(&upload(id, 0, len, PNG))?;
    }
    rejected(&mut client, upload("e", 0, len, PNG));
    rejected(
        &mut client,
        ask("chat-1", "turn", &["a", "b", "c", "d", "e"]),
    );
    client.command(&Command::DropImage {
        session_id: "chat-1".into(),
        turn_id: "turn".into(),
        image_id: "d".into(),
    })?;
    rejected(&mut client, ask("chat-1", "turn", &["d"]));
    client.command(&upload("e", 0, len, PNG))?;
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("loopback");
        let payload: serde_json::Value =
            serde_json::from_slice(&read_request(&mut stream)).expect("json");
        let content = payload["messages"][0]["content"].as_array().expect("parts");
        assert_eq!(content.len(), 5);
        assert_eq!(content[0]["text"], "分析图像");
        for part in &content[1..] {
            assert_eq!(
                part["image_url"]["url"],
                format!("data:image/png;base64,{PNG}")
            );
        }
        let body = full_body();
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).expect("headers");
        stream.write_all(&body).expect("response");
    });
    let command = ask("chat-1", "turn", &["a", "b", "c", "e"]);
    let db = flint_storage::History::read_only(&store)?;
    assert_eq!(db.chat_sessions(None)?.0[1].planner, Some(true));
    client.command(&command)?;
    assert_eq!(db.chat_sessions(None)?.0[0].planner, None);
    drop(db);
    let mut cursor = SessionCursor {
        session_id: "chat-1".into(),
        after: None,
    };
    until(&mut client, &mut cursor, |payload| {
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Completed
            }
        )
    })?;
    worker.join().expect("HTTP worker");
    rejected(&mut client, command);
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let query = Command::SearchHistory {
        query: "你好".into(),
        workspace_id: None,
        limit: 5,
    };
    let Reply::SearchResults { results } = client.command(&query)? else {
        panic!("results")
    };
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].session_id, "chat-1");
    assert_eq!(results[0].turn_no, 1);
    assert!(results[0].snippet.contains("\x02你好\x03"));
    assert!(!results[0].snippet.contains(PNG));
    let db = flint_storage::History::read_only(&store)?;
    assert_eq!(db.blobs().read_range(hash, 0, 1024)?, bytes);
    assert_eq!(db.page("chat-1", None, 1)?[0].user_text, "分析图像");
    client.command(&Command::DeleteSession {
        session_id: "chat-1".into(),
    })?;
    assert!(db.blobs().open_verified(hash).is_err());
    assert!(matches!(client.command(&query)?,Reply::SearchResults{results} if results.is_empty()));
    drop(client);
    server.shutdown()?;
    Ok(())
}
