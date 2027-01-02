//! One real desktop daemon, store and loopback provider per scenario.
use flint_daemon::{LocalHistoryClient, LocalHistoryServer};
use flint_protocol::{
    ByokFormat, DesktopCommand as Command, DesktopReply as Reply, EventPage, ModelConfig, ModelRef,
    ModelRole, Payload, ProviderConfig, ReasoningEffort, RoleRouting, SessionCursor, Subscribe,
    TaskState, WireU64,
};
use flint_storage::History;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::TcpStream,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, runtime::Runtime};

pub type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
// Deadlock guard only. Requests wait on socket readiness and Subscribe waits
// for committed events. Neither Git startup nor latency samples have a speed goal.
const TIMEOUT: Duration = Duration::from_secs(90);
pub const TURN: &str = "eval";
pub const MODEL: &str = "gpt-5";

pub fn loopback_model() -> ModelRef {
    ModelRef {
        provider_id: "eval".into(),
        model_id: MODEL.into(),
        reasoning_effort: Some(ReasoningEffort::High),
    }
}

pub struct Harness {
    pub client: LocalHistoryClient,
    server: LocalHistoryServer,
    provider: TcpListener,
    runtime: Runtime,
    dir: tempfile::TempDir,
    pub store: PathBuf,
    pub root: PathBuf,
    pub workspace: u32,
    pub session: String,
    pub events: Vec<Payload>,
    requests: usize,
}

impl Harness {
    pub fn open() -> Test<Self> {
        // A shared Cargo target can be nested in a Git checkout. The daemon
        // deliberately rejects subdirectories of a repo as direct workspaces.
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("project");
        fs::create_dir(&root)?;
        let store = dir.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let provider = runtime.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("test entropy");
        client.command(&Command::SaveProvider {
            provider: ProviderConfig {
                id: "eval".into(),
                name: "Loopback".into(),
                format: ByokFormat::OpenAiCompatible,
                base_url: format!("http://{}/v1", provider.local_addr()?),
                enabled: true,
            },
            credential: Some(u128::from_le_bytes(bytes).to_string()),
        })?;
        client.command(&Command::SaveModel {
            model: ModelConfig {
                provider_id: "eval".into(),
                model_id: MODEL.into(),
                display_name: MODEL.into(),
                enabled: true,
                context_limit: Some(65536),
                supports_reasoning: Some(true),
                custom_pricing: Some(true),
                multiplier: "1.25".into(),
                input_price: Some("2".into()),
                output_price: Some("4".into()),
                cache_read_price: Some("0.00000001".into()),
                cache_write_price: None,
                input_tier: None,
            },
        })?;
        client.command(&Command::SetRouting {
            routing: RoleRouting {
                executor: Some(loopback_model()),
                ..RoleRouting::default()
            },
        })?;
        let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
            root_path: root.display().to_string(),
        })?
        else {
            return Err("workspace missing".into());
        };
        let mut harness = Self {
            client,
            server,
            provider,
            runtime,
            dir,
            store,
            root,
            workspace: workspace.workspace_id,
            session: String::new(),
            events: Vec::new(),
            requests: 0,
        };
        harness.new_session()?;
        Ok(harness)
    }

    pub fn new_session(&mut self) -> Test {
        let Reply::Created { session } = self.client.command(&Command::Create {
            workspace_id: Some(self.workspace),
        })?
        else {
            return Err("session missing".into());
        };
        assert_ne!(self.session, session.session_id);
        self.session = session.session_id;
        self.events.clear();
        Ok(())
    }

    pub fn history(&self) -> Test<History> {
        Ok(History::read_only(&self.store)?)
    }

    pub fn send(&mut self, prompt: &str) -> Test {
        self.send_as(ModelRole::Executor, prompt)
    }

    pub fn send_as(&mut self, role: ModelRole, prompt: &str) -> Test {
        let reply = self.client.command(&Command::Send {
            session_id: self.session.clone(),
            turn_id: TURN.into(),
            role,
            mode: None,
            prompt: prompt.into(),
        })?;
        assert!(matches!(reply, Reply::Accepted {}));
        Ok(())
    }

    // Wait on socket readiness without introducing a polling interval in the timings.
    pub fn request(&mut self) -> Test<Request> {
        let (socket, _) = self
            .runtime
            .block_on(async { tokio::time::timeout(TIMEOUT, self.provider.accept()).await })??;
        let socket = socket.into_std()?;
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        let mut reader = BufReader::new(&socket);
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        assert_eq!(request_line, "POST /v1/chat/completions HTTP/1.1\r\n");
        let mut length = None;
        for line in reader.by_ref().lines() {
            let line = line?;
            if line.is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                length = Some(value.trim().parse::<u64>()?);
            }
        }
        let body: Value = serde_json::from_reader(reader.take(length.ok_or("no body length")?))?;
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["stream"], true);
        self.requests += 1;
        Ok(Request {
            socket,
            body,
            number: self.requests,
        })
    }

    pub fn until(&mut self, stop: impl Fn(&Payload) -> bool) -> Test {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let query = serde_json::to_vec(&Subscribe {
                cursor: SessionCursor {
                    session_id: self.session.clone(),
                    after: Some(WireU64(self.events.len() as u64)),
                },
            })?;
            let page: EventPage = serde_json::from_slice(&self.client.query(&query)?)?;
            for event in page.events {
                assert_eq!(event.sequence.0, self.events.len() as u64 + 1);
                assert_eq!(event.session_id, self.session);
                assert_eq!(event.turn_id, TURN);
                let found = stop(&event.payload);
                if !found {
                    match &event.payload {
                        Payload::TaskStateChanged {
                            state:
                                state @ (TaskState::Completed
                                | TaskState::Failed
                                | TaskState::Cancelled
                                | TaskState::BudgetExceeded),
                        } => return Err(format!("unexpected terminal state {state:?}").into()),
                        Payload::ApprovalRequested { .. } => {
                            return Err("unexpected approval".into());
                        }
                        _ => {}
                    }
                }
                self.events.push(event.payload);
                if found {
                    return Ok(());
                }
            }
        }
        Err("desktop event timeout".into())
    }

    pub fn finish(&mut self, expected: TaskState) -> Test {
        self.until(
            |event| matches!(event, Payload::TaskStateChanged { state } if *state == expected),
        )
    }

    pub fn tools(&self) -> Vec<bool> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Payload::ToolCompleted { success, .. } => Some(*success),
                _ => None,
            })
            .collect()
    }

    pub fn close(mut self) -> Test {
        // Remove the test key from the platform store as well as the temporary DB.
        self.client.command(&Command::RemoveProvider {
            provider_id: "eval".into(),
        })?;
        drop(self.client);
        self.server.shutdown()?;
        // Keep listening through shutdown. An extra probe/replay cannot be hidden
        // by connection refusal after the last scripted response.
        let listener = self.provider.into_std()?;
        listener.set_nonblocking(true)?;
        match listener.accept() {
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
            Ok(_) => return Err("extra provider request".into()),
        }
        self.dir.close()?;
        Ok(())
    }
}

pub struct Request {
    socket: TcpStream,
    pub body: Value,
    number: usize,
}

pub fn usage(output: u32, reasoning: u32) -> Value {
    json!({"choices":[], "usage":{
        "prompt_tokens":12, "prompt_tokens_details":{"cached_tokens":3},
        "completion_tokens":output, "completion_tokens_details":{"reasoning_tokens":reasoning}
    }})
}

impl Request {
    pub fn reject(mut self, status: u16, headers: &str) -> Test {
        write!(
            self.socket,
            "HTTP/1.1 {status} Test\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
        )?;
        Ok(())
    }

    pub fn sse(mut self, events: &[Value], done: bool) -> Test {
        let mut data = String::new();
        for event in events {
            data.push_str(&format!("data: {event}\n\n"));
        }
        if done {
            data.push_str("data: [DONE]\n\n");
        }
        write!(
            self.socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
            data.len()
        )?;
        Ok(())
    }

    pub fn answer(self) -> Test {
        self.answer_with_usage(4)
    }

    pub fn answer_with_usage(self, output: u32) -> Test {
        self.sse(
            &[
                json!({"choices":[{"delta":{"content":"done"}}]}),
                usage(output, 0),
            ],
            true,
        )
    }

    pub fn calls(self, calls: &[(&str, Value)]) -> Test {
        let tools: Vec<_> = calls
            .iter()
            .enumerate()
            .map(|(i, (name, args))| {
                json!({"index":i, "id":format!("call-{}-{i}", self.number), "type":"function",
                   "function":{"name":name, "arguments":args.to_string()}})
            })
            .collect();
        let delta =
            json!({"choices":[{"delta":{"tool_calls":tools},"finish_reason":"tool_calls"}]});
        self.sse(&[delta, usage(4, 0)], true)
    }
}
