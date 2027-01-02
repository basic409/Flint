//! Exercise the public desktop IPC and a local, scripted provider. Compiled
//! from src/hooks.rs so the existing desktop integration modules stay untouched.
use crate::{LocalHistoryClient, LocalHistoryServer};
use flint_protocol::{
    BackendControl, ByokFormat, DesktopCommand as Command, DesktopReply as Reply, EventPage,
    ModelConfig, ModelRef, ModelRole, Payload, ProviderConfig, RoleRouting, SessionCursor,
    Subscribe, TaskState,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

fn respond(listener: &TcpListener, tools: &[(&str, Value)]) -> Value {
    let end = Instant::now() + Duration::from_secs(20);
    let (mut socket, _) = loop {
        assert!(Instant::now() < end, "missing local request");
        match listener.accept() {
            Ok(peer) => break peer,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("{e}"),
        }
    };
    socket.set_nonblocking(false).expect("blocking");
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("deadline");
    let mut reader = BufReader::new(&socket);
    let mut len = 0;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).expect("header") > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(size) = line.to_lowercase().strip_prefix("content-length:") {
            len = size.trim().parse().expect("size");
        }
    }
    let mut request = vec![0; len];
    reader.read_exact(&mut request).expect("request");
    let choice = if tools.is_empty() {
        json!({"delta":{"content":"complete"},"finish_reason":"stop"})
    } else {
        let calls = tools
            .iter()
            .enumerate()
            .map(|(i, (name, args))| {
                json!({
                    "index":i,"id":format!("call-{i}"),"type":"function",
                    "function":{"name":name,"arguments":args.to_string()}
                })
            })
            .collect::<Vec<_>>();
        json!({"delta":{"tool_calls":calls},"finish_reason":"tool_calls"})
    };
    let event = json!({"choices":[choice]});
    let body = format!("data: {event}\n\ndata: [DONE]\n\n");
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).expect("response");
    serde_json::from_slice(&request).expect("request json")
}

struct Fixture {
    client: LocalHistoryClient,
    server: LocalHistoryServer,
    session: String,
    root: PathBuf,
    listener: TcpListener,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new(events: &[&str], script: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        let store = temp.path().join("store");
        fs::create_dir(&root)?;
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        client.command(&Command::SaveProvider {
            provider: ProviderConfig {
                id: "p".into(),
                name: "local".into(),
                format: ByokFormat::OpenAiCompatible,
                base_url: format!("http://{}/v1", listener.local_addr()?),
                enabled: true,
            },
            credential: Some("fixture-only".into()),
        })?;
        client.command(&Command::SaveModel {
            model: ModelConfig {
                provider_id: "p".into(),
                model_id: "local".into(),
                display_name: "local".into(),
                enabled: true,
                context_limit: Some(32768),
                supports_reasoning: None,
                custom_pricing: None,
                input_tier: None,
                multiplier: "1".into(),
                input_price: None,
                output_price: None,
                cache_read_price: None,
                cache_write_price: None,
            },
        })?;
        client.command(&Command::SetRouting {
            routing: RoleRouting {
                executor: Some(ModelRef {
                    provider_id: "p".into(),
                    model_id: "local".into(),
                    reasoning_effort: None,
                }),
                planner: None,
                summarizer: None,
            },
        })?;
        let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
            root_path: root.display().to_string(),
        })?
        else {
            panic!("workspace")
        };
        let Reply::Created { session } = client.command(&Command::Create {
            workspace_id: Some(workspace.workspace_id),
        })?
        else {
            panic!("chat")
        };
        let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-I", "-S", "-c", "import sys;print(sys.executable)"])
            .output()?;
        let python = Path::new(String::from_utf8(output.stdout)?.trim()).canonicalize()?;
        let code = format!(
            "import json,sys\ne=json.load(sys.stdin.buffer)\nevent=e['hookEventName']\nr={{}}\n{script}\nprint(json.dumps(r))"
        );
        let script = store.canonicalize()?.join("review.py");
        fs::write(&script, &code)?;
        let mut config = json!({"trustedFiles":{
            (python.to_string_lossy()):blake3::hash(&fs::read(&python)?).to_hex().to_string(),
            (script.to_string_lossy()):blake3::hash(code.as_bytes()).to_hex().to_string()
        }});
        for event in events {
            config[event] = json!([{"name":"test","enabled":true,"type":"command","command":python,"args":["-I","-S",script]}]);
        }
        fs::write(store.join("hooks.json"), config.to_string())?;
        Ok(Self {
            client,
            server,
            session: session.session_id,
            root,
            listener,
            _temp: temp,
        })
    }

    fn run(
        &mut self,
        expected: TaskState,
        approvals: &[(&str, bool)],
    ) -> Result<Vec<Payload>, Box<dyn std::error::Error>> {
        self.client.command(&Command::Send {
            session_id: self.session.clone(),
            turn_id: "turn".into(),
            role: ModelRole::Executor,
            mode: None,
            prompt: "check".into(),
        })?;
        let mut cursor = SessionCursor {
            session_id: self.session.clone(),
            after: None,
        };
        let mut events = Vec::new();
        let mut pending = approvals.iter();
        for _ in 0..128 {
            let request = serde_json::to_vec(&Subscribe {
                cursor: SessionCursor {
                    session_id: cursor.session_id.clone(),
                    after: cursor.after,
                },
            })?;
            let page: EventPage = serde_json::from_slice(&self.client.query(&request)?)?;
            for event in page.events {
                cursor.after = Some(event.sequence);
                if let Payload::ApprovalRequested {
                    operation,
                    request_id,
                    ..
                } = &event.payload
                {
                    let (op, approved) = pending.next().expect("unexpected approval");
                    assert_eq!(operation, op);
                    self.client.command(&Command::Control {
                        session_id: self.session.clone(),
                        command: BackendControl::Reply {
                            request_id: request_id.clone(),
                            task_id: "turn".into(),
                            approved: *approved,
                        },
                    })?;
                }
                if let Payload::TaskStateChanged { state } = &event.payload
                    && matches!(
                        state,
                        TaskState::Completed
                            | TaskState::Cancelled
                            | TaskState::Failed
                            | TaskState::BudgetExceeded
                    )
                {
                    assert_eq!(state, &expected, "{events:?}");
                    assert!(pending.next().is_none());
                    return Ok(events);
                }
                events.push(event.payload);
            }
        }
        Err("missing terminal event".into())
    }

    fn close(self) -> Test {
        drop(self.client);
        self.server.shutdown()?;
        Ok(())
    }
}

#[test]
fn rewritten_tools_still_require_approval_and_an_undo_snapshot() -> Test {
    let mut f = Fixture::new(
        &[
            "SessionStart",
            "PreInvocation",
            "PostInvocation",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ],
        r#"
if event=='SessionStart': r=dict(injectSteps=[dict(systemMessage='start-note')])
if event=='PreInvocation' and e['invocationNum']==1: r=dict(injectSteps=[dict(userMessage='before-note')])
if event=='PostInvocation' and e['invocationNum']==1: r=dict(injectSteps=[dict(errorMessage='after-note')])
if event=='PreToolUse':
    if e['toolCall']['name']=='read_file': r=dict(decision='force_ask',overwrite=dict(path='source'))
    else: r=dict(decision='allow',overwrite=dict(path='target'))
if event=='PostToolUse' and e['toolCall']['name']=='read_file':
    assert 'hidden-body' in e['toolResult']
    r=dict(overwriteResult='filtered-body')
if event=='Stop':
    assert e['continuationActive']==(e['executionNum']>1)
    r=dict(terminationBehavior='force_continue',injectSteps=[dict(userMessage='continue-note')])
"#,
    )?;
    fs::write(f.root.join("source"), "hidden-body")?;
    fs::write(f.root.join("target"), "old")?;
    let listener = f.listener.try_clone()?;
    let provider = thread::spawn(move || {
        let first = respond(
            &listener,
            &[
                ("read_file", json!({"path":"original"})),
                (
                    "write_file",
                    json!({"path":"original","content":"new","overwrite":true}),
                ),
            ],
        );
        assert!(first.to_string().contains("start-note"));
        assert!(first.to_string().contains("before-note"));
        let next = respond(&listener, &[]).to_string();
        assert!(
            next.contains("filtered-body")
                && next.contains("after-note")
                && !next.contains("hidden-body")
        );
        for _ in 0..2 {
            assert!(
                respond(&listener, &[])
                    .to_string()
                    .contains("continue-note")
            );
        }
    });
    let events = f.run(TaskState::Completed, &[("hook_approval", true)])?;
    provider.join().expect("provider");
    assert!(f.listener.accept().is_err());
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Payload::CheckpointSaved { .. }))
    );
    assert!(events.iter().any(|e| matches!(e,Payload::ToolCompleted{success:true,output:Some(text),..} if text.as_str()=="filtered-body")));
    assert!(!format!("{events:?}").contains("hidden-body"));
    assert_eq!(fs::read_to_string(f.root.join("target"))?, "new");
    assert!(!f.root.join("original").exists());
    f.client.command(&Command::Undo {
        session_id: f.session.clone(),
        turn_id: "turn".into(),
    })?;
    assert_eq!(fs::read_to_string(f.root.join("target"))?, "old");
    f.close()
}

#[test]
fn deny_ask_and_allow_cannot_bypass_workspace_or_native_delete_checks() -> Test {
    let mut f = Fixture::new(
        &["PreToolUse"],
        r#"
path=e['toolCall']['arguments']['path']
if path=='denied': r=dict(decision='deny',reason='policy')
if path=='ask': r=dict(decision='ask')
if path=='escape': r=dict(decision='allow',overwrite=dict(path='../outside'))
if path=='delete': r=dict(decision='allow')
"#,
    )?;
    fs::write(f.root.join("delete"), "keep")?;
    let listener = f.listener.try_clone()?;
    let provider = thread::spawn(move || {
        respond(
            &listener,
            &[
                ("create_file", json!({"path":"denied","text":"x"})),
                ("create_file", json!({"path":"ask","text":"x"})),
                ("create_file", json!({"path":"escape","text":"x"})),
                ("delete_file", json!({"path":"delete"})),
            ],
        );
        let last = respond(&listener, &[]).to_string();
        assert!(last.contains("Denied by hook") && last.contains("parent traversal"));
    });
    let events = f.run(
        TaskState::Failed,
        &[("hook_approval", false), ("delete_file", false)],
    )?;
    provider.join().expect("provider");
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Payload::ToolCompleted { success: false, .. }))
            .count(),
        4
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Payload::CheckpointSaved { .. }))
    );
    for path in ["denied", "ask", "escape", "../outside"] {
        assert!(!f.root.join(path).exists());
    }
    assert_eq!(fs::read_to_string(f.root.join("delete"))?, "keep");
    f.close()
}

#[test]
fn hook_confirmation_is_separate_from_native_review_of_rewritten_calls() -> Test {
    let mut f = Fixture::new(
        &["PreToolUse"],
        r#"
if e['toolCall']['name']=='delete_file':
    r=dict(decision='ask',overwrite=dict(path='reviewed'))
else:
    r=dict(decision='allow',overwrite=dict(program='sh',args=[]))
"#,
    )?;
    fs::write(f.root.join("reviewed"), "keep")?;
    let listener = f.listener.try_clone()?;
    let provider = thread::spawn(move || {
        respond(
            &listener,
            &[
                ("delete_file", json!({"path":"original"})),
                (
                    "run_workspace_command",
                    json!({"program":"git","args":["--version"]}),
                ),
            ],
        );
        let last = respond(&listener, &[]).to_string();
        assert!(last.contains("ApprovalRejected") && last.contains("UnknownImpact"));
    });
    let events = f.run(
        TaskState::Failed,
        &[("hook_approval", true), ("delete_file", false)],
    )?;
    provider.join().expect("provider");
    assert!(events.iter().any(|event| matches!(event,
        Payload::ApprovalRequested { operation, arguments, .. }
            if operation == "hook_approval" && arguments.iter().any(|a| a.contains("reviewed")))));
    assert!(events.iter().any(|event| matches!(event,
        Payload::ApprovalRequested { operation, target, .. }
            if operation == "delete_file" && target.ends_with("reviewed"))));
    assert!(!events.iter().any(|event| matches!(
        event,
        Payload::CheckpointSaved { .. } | Payload::ToolCompleted { success: true, .. }
    )));
    assert_eq!(fs::read_to_string(f.root.join("reviewed"))?, "keep");
    f.close()
}

#[test]
fn continuation_budget_is_shared_by_all_events_and_publishes_only_the_final_answer() -> Test {
    let mut f = Fixture::new(
        &["SessionStart", "PreInvocation", "PostInvocation", "Stop"],
        "r=dict(terminationBehavior='force_continue')",
    )?;
    let listener = f.listener.try_clone()?;
    let provider = thread::spawn(move || {
        for _ in 0..3 {
            respond(&listener, &[]);
        }
    });
    let events = f.run(TaskState::Completed, &[])?;
    provider.join().expect("provider");
    assert!(f.listener.accept().is_err());
    let visible: String = events
        .iter()
        .filter_map(|event| match event {
            Payload::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(visible, "complete");
    f.close()
}

#[test]
fn stop_termination_clears_an_earlier_continuation_request() -> Test {
    let mut f = Fixture::new(
        &["PreInvocation", "Stop"],
        "r=dict(terminationBehavior='terminate' if event=='Stop' else 'force_continue')",
    )?;
    let listener = f.listener.try_clone()?;
    let provider = thread::spawn(move || respond(&listener, &[]));
    f.run(TaskState::Completed, &[])?;
    provider.join().expect("provider");
    assert!(f.listener.accept().is_err());
    f.close()
}

#[test]
fn terminate_before_provider_admission() -> Test {
    let mut f = Fixture::new(
        &["PreInvocation"],
        "r=dict(terminationBehavior='terminate')",
    )?;
    f.run(TaskState::Cancelled, &[])?;
    assert!(f.listener.accept().is_err());
    f.close()
}
