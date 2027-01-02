//! Real desktop IPC and SQLite, with a loopback provider controlled by the test.
//! Holding a request open gives the second client a deterministic busy window.
use flint_daemon::{LocalHistoryClient, LocalHistoryServer, LocalIpcError};
use flint_protocol::{
    BackendControl, BackendError, BudgetConfig, BudgetSummary, ByokFormat, CompactionState,
    CompressionConfig, Confidence, DesktopCommand as Command, DesktopReply as Reply,
    DesktopSettings, EventPage, HistoryPage, HistoryQuery, ModelConfig, ModelRef, ModelRole,
    Payload, ProviderConfig, RoleRouting, SessionCursor, Subscribe, TaskState, UsageEntry, WireU64,
};
use flint_storage::{History, StoredText};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const TIMEOUT: Duration = Duration::from_secs(15);
const LIMITS: BudgetConfig = BudgetConfig {
    context_warn_percent: 83,
    session_budget_usd_micros: Some(60),
    daily_budget_usd_micros: Some(90),
    confirm_before_over_budget: true,
};

fn model(id: &str) -> ModelRef {
    ModelRef {
        provider_id: "local".into(),
        model_id: id.into(),
        reasoning_effort: None,
    }
}

// Only an observed result unblocks a step. The delay just limits idle polling.
fn poll<T>(what: &str, mut probe: impl FnMut() -> Test<Option<T>>) -> Test<T> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = probe()? {
            return Ok(value);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("timed out waiting for {what} after {TIMEOUT:?}").into());
        }
        thread::sleep(left.min(Duration::from_millis(10)));
    }
}

fn save_settings(client: &mut LocalHistoryClient, command: &Command) -> Test<DesktopSettings> {
    let Reply::Settings { settings } = client.command(command)? else {
        panic!("expected updated settings")
    };
    Ok(settings)
}

// These are the save operations emitted by the desktop template importer.
fn configure(client: &mut LocalHistoryClient, provider: &TcpListener) -> Test {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("test entropy");
    let mut save = |command| save_settings(client, &command);
    save(Command::SaveProvider {
        provider: ProviderConfig {
            id: "local".into(),
            name: "本地回放".into(),
            format: ByokFormat::OpenAiCompatible,
            base_url: format!("http://{}/v1", provider.local_addr()?),
            enabled: true,
        },
        credential: Some(u128::from_le_bytes(bytes).to_string()),
    })?;
    for (id, rates) in [
        ("worker", Some(("2", "4"))),
        ("memo", Some(("4", "6"))),
        ("unpriced", None),
    ] {
        save(Command::SaveModel {
            model: ModelConfig {
                provider_id: "local".into(),
                model_id: id.into(),
                display_name: id.into(),
                enabled: true,
                context_limit: Some(8192),
                supports_reasoning: None,
                custom_pricing: Some(rates.is_some()),
                multiplier: "1".into(),
                input_price: rates.map(|r| r.0.into()),
                output_price: rates.map(|r| r.1.into()),
                input_tier: None,
                cache_read_price: None,
                cache_write_price: None,
            },
        })?;
    }
    let saved = save(Command::SetRouting {
        routing: RoleRouting {
            executor: Some(model("worker")),
            planner: Some(model("unpriced")),
            summarizer: Some(model("memo")),
            ..Default::default()
        },
    })?;
    assert_eq!(saved.providers.len(), 1);
    assert_eq!(saved.models.len(), 3);
    assert!(saved.routing.executor == Some(model("worker")));
    assert!(saved.routing.summarizer == Some(model("memo")));
    assert!(saved.routing.planner == Some(model("unpriced")));
    Ok(())
}

struct Chat {
    client: LocalHistoryClient,
    server: LocalHistoryServer,
    provider: TcpListener,
    dir: tempfile::TempDir,
    id: String,
    after: Option<WireU64>,
}

impl Chat {
    fn open() -> Test<Self> {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
        let server = LocalHistoryServer::desktop(&dir.path().join("store"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let provider = TcpListener::bind(("127.0.0.1", 0))?;
        provider.set_nonblocking(true)?;
        configure(&mut client, &provider)?;
        let root = dir.path().join("project");
        fs::create_dir(&root)?;
        let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
            root_path: root.to_string_lossy().into_owned(),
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
        Ok(Self {
            client,
            server,
            provider,
            dir,
            id: session.session_id,
            after: None,
        })
    }

    fn store(&self) -> PathBuf {
        self.dir.path().join("store")
    }

    fn close(mut self) -> Test {
        // On Unix the temporary database references a separate system store item.
        let saved = save_settings(
            &mut self.client,
            &Command::RemoveProvider {
                provider_id: "local".into(),
            },
        )?;
        assert!(saved.providers.is_empty() && saved.models.is_empty());
        drop(self.client);
        self.server.shutdown()?;
        self.dir.close()?;
        Ok(())
    }

    fn restart(self) -> Test<Self> {
        let store = self.store();
        drop(self.client);
        self.server.shutdown()?;
        let server = LocalHistoryServer::desktop(&store)?;
        let client = LocalHistoryClient::connect(server.endpoint())?;
        Ok(Self {
            client,
            server,
            ..self
        })
    }

    fn request(&self, expected_model: &str) -> Test<(TcpStream, Value)> {
        let stream = poll(&format!("{expected_model} request"), || {
            match self.provider.accept() {
                Ok((stream, _)) => Ok(Some(stream)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e.into()),
            }
        })?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut reader = BufReader::new(&stream);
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
        let body: Value =
            serde_json::from_reader(reader.take(length.ok_or("missing body length")?))?;
        assert_eq!(body["model"], expected_model);
        assert_eq!(body["stream"], true);
        Ok((stream, body))
    }

    fn accept(&mut self, command: Command) -> Test {
        assert!(matches!(self.client.command(&command)?, Reply::Accepted {}));
        Ok(())
    }

    fn send(&mut self, turn: &str, prompt: &str) -> Test {
        self.accept(Command::Send {
            session_id: self.id.clone(),
            turn_id: turn.into(),
            prompt: prompt.into(),
            mode: None,
            role: ModelRole::Executor,
        })
    }

    fn until(&mut self, turn: &str, mut found: impl FnMut(&Payload) -> bool) -> Test {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let query = serde_json::to_vec(&Subscribe {
                cursor: SessionCursor {
                    session_id: self.id.clone(),
                    after: self.after,
                },
            })?;
            let page: EventPage = serde_json::from_slice(&self.client.query(&query)?)?;
            for event in page.events {
                assert_eq!(event.session_id, self.id);
                assert_eq!(event.task_id, turn);
                assert_eq!(event.turn_id, turn);
                assert_eq!(event.sequence.0, self.after.map_or(1, |n| n.0 + 1));
                assert!(event.sequence.0 <= page.head.0);
                self.after = Some(event.sequence);
                if found(&event.payload) {
                    return Ok(());
                }
                if let Payload::TaskStateChanged {
                    state:
                        state @ (TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::BudgetExceeded
                        | TaskState::Completed),
                } = event.payload
                {
                    panic!("unexpected {state:?} in {turn}");
                }
            }
        }
        Err(format!("missing event in {turn} after sequence {:?}", self.after).into())
    }

    fn finish(&mut self, turn: &str, expected_model: &str, text: &str) -> Test<Value> {
        let (stream, body) = self.request(expected_model)?;
        answer(stream, text)?;
        let mut received = String::new();
        self.until(turn, |e| {
            if let Payload::TextDelta { text } = e {
                received.push_str(text);
            }
            matches!(
                e,
                Payload::TaskStateChanged {
                    state: TaskState::Completed
                }
            )
        })?;
        assert_eq!(received, text, "assistant stream for {turn}");
        Ok(body)
    }

    fn compact(&mut self) -> Test<(TcpStream, Value)> {
        assert!(matches!(
            self.client.command(&Command::CompactContext {
                session_id: self.id.clone()
            })?,
            Reply::ContextCompaction {
                state: CompactionState::Running
            }
        ));
        let (stream, body) = self.request("memo")?;
        assert!(body.get("tools").is_none());
        Ok((stream, body))
    }

    fn finish_compaction(&mut self, stream: TcpStream, memo: &str) -> Test {
        answer(stream, memo)?;
        assert_eq!(self.await_compaction()?, CompactionState::Completed);
        Ok(())
    }

    fn await_compaction(&mut self) -> Test<CompactionState> {
        poll("compaction result", || {
            let Reply::ContextCompaction { state } =
                self.client.command(&Command::CompactionStatus {
                    session_id: self.id.clone(),
                })?
            else {
                panic!("status")
            };
            Ok((state != CompactionState::Running).then_some(state))
        })
    }

    fn select(&self, id: &str) -> Command {
        Command::SelectModel {
            session_id: self.id.clone(),
            model: Some(model(id)),
        }
    }

    fn budget(&mut self) -> Test<BudgetSummary> {
        self.summary(Some(self.id.clone()))
    }

    fn summary(&mut self, scope: Option<String>) -> Test<BudgetSummary> {
        let Reply::BudgetSummary {
            session_id,
            summary,
        } = self.client.command(&Command::GetBudgetSummary {
            session_id: scope.clone(),
        })?
        else {
            panic!("budget")
        };
        assert_eq!(session_id, scope);
        Ok(summary)
    }
}

fn ledger(client: &mut LocalHistoryClient, id: &str) -> Test<Vec<UsageEntry>> {
    let Reply::UsagePage {
        session_id,
        mut records,
        next_before_sequence,
    } = client.command(&Command::ReadUsage {
        session_id: id.into(),
        before_sequence: None,
        limit: 10,
    })?
    else {
        panic!("ledger")
    };
    assert_eq!(session_id, id);
    assert_eq!(next_before_sequence, None);
    records.reverse();
    Ok(records)
}

fn check_summary(body: &Value, previous: &str, turn: u32, user: &str, assistant: &str) -> Test {
    let messages = body["messages"].as_array().expect("summary messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
    let source: Value =
        serde_json::from_str(messages[1]["content"].as_str().expect("summary input"))?;
    assert_eq!(source["previous_through"], turn - 1);
    assert_eq!(source["previous"], previous);
    let turns = source["turns"].as_array().expect("source turns");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["number"], turn);
    assert_eq!(turns[0]["user"], user);
    assert_eq!(turns[0]["assistant"], assistant);
    Ok(())
}

fn dialogue(body: &Value) -> &[Value] {
    let messages = body["messages"].as_array().expect("messages");
    if messages[0]["role"] == "system" {
        &messages[1..]
    } else {
        messages
    }
}

fn reply(mut stream: TcpStream, events: &[Value]) -> Test {
    let mut body = String::new();
    for event in events {
        body.push_str(&format!("data: {event}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

fn answer(stream: TcpStream, text: &str) -> Test {
    // Two cumulative reports must leave one final charge per request.
    reply(
        stream,
        &[
            json!({"choices":[{"delta":{"content":text}}],"usage":{"prompt_tokens":10,"completion_tokens":1}}),
            json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,
                "prompt_tokens_details":{"cached_tokens":0}}}),
        ],
    )
}

fn call(stream: TcpStream, name: &str, path: &str) -> Test {
    let tool = json!({"index":0, "id":"action", "type":"function",
        "function":{"name":name,"arguments":json!({"path":path}).to_string()}});
    reply(
        stream,
        &[json!({"choices":[{"delta":{"tool_calls":[tool]},"finish_reason":"tool_calls"}]})],
    )
}

#[test]
fn manual_summary_and_unpriced_turns_keep_utc_and_session_ledgers_distinct() -> Test {
    let mut chat = Chat::open()?;
    let saved = save_settings(
        &mut chat.client,
        &Command::SetBudgetConfig { budget: LIMITS },
    )?;
    assert_eq!(saved.budget, LIMITS);
    chat.send("first", "第一轮约束")?;
    chat.finish("first", "worker", "保留换行")?;
    let first = chat.budget()?;
    assert_eq!(first.session_usd_micros, WireU64(40));
    assert!(!first.session_has_unknown_cost);

    chat.accept(chat.select("unpriced"))?;
    chat.send("second", "第二轮补充")?;
    let next = chat.finish("second", "unpriced", "保留编码")?;
    assert_eq!(
        dialogue(&next),
        [
            json!({"role":"user","content":"第一轮约束"}),
            json!({"role":"assistant","content":"保留换行"}),
            json!({"role":"user","content":"第二轮补充"}),
        ]
    );
    let partial = chat.budget()?;
    assert_eq!(partial.session_usd_micros, first.session_usd_micros);
    assert!(partial.session_has_unknown_cost);

    let (stream, body) = chat.compact()?;
    // Compact the older half. The most recent turn stays verbatim.
    check_summary(&body, "", 1, "第一轮约束", "保留换行")?;
    assert!(!body["messages"].to_string().contains("第二轮补充"));
    chat.finish_compaction(stream, "交接要求保留换行")?;
    let over = chat.budget()?;
    assert_eq!(over.session_usd_micros, WireU64(110));
    assert!(over.session_usd_micros.0 > LIMITS.session_budget_usd_micros.expect("limit"));
    assert!(over.session_has_unknown_cost);

    chat.accept(chat.select("worker"))?;
    chat.send("third", "继续检查")?;
    let next = chat.finish("third", "worker", "检查完毕")?;
    let replay = dialogue(&next);
    assert_eq!(replay.len(), 5);
    assert_eq!(replay[0]["role"], "user");
    assert!(
        replay[0]["content"]
            .as_str()
            .expect("cursor")
            .contains("through #1.")
    );
    assert_eq!(
        replay[1..],
        [
            json!({"role":"assistant","content":"交接要求保留换行"}),
            json!({"role":"user","content":"第二轮补充"}),
            json!({"role":"assistant","content":"保留编码"}),
            json!({"role":"user","content":"继续检查"}),
        ]
    );
    assert!(!next["messages"].to_string().contains("第一轮约束"));
    let records = ledger(&mut chat.client, &chat.id)?;
    let expected = [
        (1, "worker", ModelRole::Executor),
        (2, "unpriced", ModelRole::Executor),
        (1, "memo", ModelRole::Summarizer),
        (3, "worker", ModelRole::Executor),
    ];
    assert_eq!(records.len(), expected.len());
    for (record, (turn, model, role)) in records.iter().zip(expected) {
        assert_eq!(record.turn_no, turn);
        assert_eq!(record.usage.model, model);
        assert_eq!(record.usage.role, role);
        assert_eq!(record.usage.confidence, Confidence::Reported);
        assert_eq!(record.usage.input_tokens, Some(10));
        assert_eq!(record.usage.output_tokens, Some(5));
    }
    let Reply::UsageTotals { session_id, totals } =
        chat.client.command(&Command::ReadUsageTotals {
            session_id: chat.id.clone(),
        })?
    else {
        panic!("totals")
    };
    assert_eq!(session_id, chat.id);
    assert_eq!(totals.request_count, WireU64(4));
    assert_eq!(totals.display.unknown_requests, WireU64(1));
    assert_eq!(totals.input_tokens, Some(WireU64(40)));
    assert_eq!(totals.output_tokens, Some(WireU64(20)));

    // Shift only admission times. The prices, usage, and request IDs all came
    // through the live stream, including the separately metered summary.
    let sql = rusqlite::Connection::open(chat.store().join("history.sqlite3"))?;
    let midnight = || {
        sql.query_row("SELECT unixepoch('now','start of day')*1000", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    for (offsets, daily, unknown_today) in [
        ([-1, 86_400_000, 0, 86_399_999], 110, false),
        ([-1, 1, 0, 86_400_000], 70, true),
    ] {
        // Rebase if real UTC midnight fell between the injection and the IPC reads.
        let (session, global) = poll("stable UTC day", || {
            let day = midnight()?;
            let tx = sql.unchecked_transaction()?;
            for (record, offset) in records.iter().zip(offsets) {
                assert_eq!(
                    tx.execute(
                        "UPDATE usage_snapshots SET recorded_at_ms=?1 WHERE request_id=?2",
                        rusqlite::params![day + offset, record.usage.request_id],
                    )?,
                    1
                );
            }
            tx.commit()?;
            let pair = (chat.budget()?, chat.summary(None)?);
            Ok((midnight()? == day).then_some(pair))
        })?;
        let expected = BudgetSummary {
            session_usd_micros: WireU64(150),
            session_has_unknown_cost: true,
            daily_usd_micros: WireU64(daily),
            daily_has_unknown_cost: unknown_today,
        };
        assert_eq!(session, expected);
        assert_eq!(
            global,
            BudgetSummary {
                session_usd_micros: WireU64(0),
                session_has_unknown_cost: false,
                ..expected
            }
        );
    }
    drop(sql);
    chat.close()
}

#[test]
fn billable_but_empty_summary_keeps_the_cursor_for_retry_after_restart() -> Test {
    let mut chat = Chat::open()?;
    chat.send("one", "必须保留甲")?;
    chat.finish("one", "worker", "已记录甲")?;
    let (stream, _) = chat.compact()?;
    chat.finish_compaction(stream, "前序摘要保留甲")?;
    chat.send("two", "新增约束乙")?;
    chat.finish("two", "worker", "已记录乙")?;
    let before = History::open(&chat.store())?.chat_context(&chat.id)?;
    let (stream, failed) = chat.compact()?;
    check_summary(&failed, "前序摘要保留甲", 2, "新增约束乙", "已记录乙")?;
    // The provider reports usage even though the memo cannot be published.
    answer(stream, " \n ")?;
    assert_eq!(chat.await_compaction()?, CompactionState::Failed);
    assert_eq!(chat.budget()?.session_usd_micros, WireU64(220));

    let mut chat = chat.restart()?;
    assert_eq!(
        History::open(&chat.store())?.chat_context(&chat.id)?,
        before
    );
    let (stream, retry) = chat.compact()?;
    assert_eq!(retry["messages"], failed["messages"]);
    chat.finish_compaction(stream, "合并约束甲乙")?;
    let after = History::open(&chat.store())?.chat_context(&chat.id)?;
    assert_eq!(after.len(), 1);
    assert!(after[0].0.contains("through #2."));
    assert_eq!(after[0].1, "合并约束甲乙");
    assert_eq!(chat.budget()?.session_usd_micros, WireU64(290));
    chat.close()
}

#[test]
fn restart_restores_imported_routes_limits_and_summary_without_rewriting_history() -> Test {
    let mut chat = Chat::open()?;
    let compression = CompressionConfig {
        auto_enabled: true,
        threshold_tokens: None,
        threshold_percent: Some(73),
    };
    save_settings(&mut chat.client, &Command::SetCompression { compression })?;
    let saved = save_settings(
        &mut chat.client,
        &Command::SetBudgetConfig { budget: LIMITS },
    )?;
    assert_eq!(saved.compression, compression);
    assert_eq!(saved.budget, LIMITS);
    assert_eq!(saved.models.len(), 3);
    assert!(saved.routing.executor == Some(model("worker")));
    assert!(saved.routing.summarizer == Some(model("memo")));
    assert!(saved.routing.planner == Some(model("unpriced")));
    for invalid in [
        Command::SetCompression {
            compression: CompressionConfig {
                threshold_tokens: Some(1),
                ..compression
            },
        },
        Command::SetBudgetConfig {
            budget: BudgetConfig {
                daily_budget_usd_micros: Some(0),
                ..LIMITS
            },
        },
    ] {
        assert!(matches!(
            chat.client.command(&invalid),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    }
    chat.send("before", "原始说明：保留字段甲")?;
    chat.finish("before", "worker", "原始答复")?;
    let (stream, _) = chat.compact()?;
    chat.finish_compaction(stream, "交接摘要：字段甲不可删除")?;
    let context = History::open(&chat.store())?.chat_context(&chat.id)?;
    assert_eq!(context.len(), 1);
    assert!(context[0].0.contains("through #1."));
    assert_eq!(context[0].1, "交接摘要：字段甲不可删除");
    let query = serde_json::to_vec(&HistoryQuery {
        session_id: chat.id.clone(),
        before: None,
        limit: 10,
    })?;
    let original: HistoryPage = serde_json::from_slice(&chat.client.query(&query)?)?;
    assert_eq!(original.turns.len(), 1);
    assert_eq!(original.turns[0].user_text, "原始说明：保留字段甲");
    assert_eq!(original.turns[0].assistant_text, "原始答复");

    let mut chat = chat.restart()?;
    let Reply::Sessions {
        settings, sessions, ..
    } = chat.client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("catalog")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, chat.id);
    assert_eq!(
        serde_json::to_value(settings)?,
        serde_json::to_value(saved)?
    );
    assert_eq!(
        History::open(&chat.store())?.chat_context(&chat.id)?,
        context
    );
    assert_eq!(
        serde_json::from_slice::<HistoryPage>(&chat.client.query(&query)?)?,
        original
    );
    assert_eq!(chat.budget()?.session_usd_micros, WireU64(110));
    chat.send("after", "继续")?;
    let resumed = chat.finish("after", "worker", "继续完成")?;
    assert_eq!(
        dialogue(&resumed),
        [
            json!({"role":"user","content":context[0].0}),
            json!({"role":"assistant","content":context[0].1}),
            json!({"role":"user","content":"继续"}),
        ]
    );
    assert!(!resumed["messages"].to_string().contains("原始说明"));
    assert_eq!(chat.budget()?.session_usd_micros, WireU64(150));
    chat.close()
}

fn check_busy(peer: &mut LocalHistoryClient, chat: &Chat, compacting: bool) -> Test {
    let reason = if compacting {
        "正在压缩上下文，请稍后再试"
    } else {
        "请先结束此会话的当前任务或审批"
    };
    let mut commands = vec![
        chat.select("unpriced"),
        Command::SelectPlanner {
            session_id: chat.id.clone(),
            enabled: true,
        },
    ];
    let compact = Command::CompactContext {
        session_id: chat.id.clone(),
    };
    if compacting {
        // Duplicate calls join the current job and must not start a second one.
        assert!(matches!(
            peer.command(&compact)?,
            Reply::ContextCompaction {
                state: CompactionState::Running
            }
        ));
    } else {
        commands.push(compact);
    }
    for command in commands {
        assert!(matches!(peer.command(&command),
            Err(LocalIpcError::Backend(BackendError::Rejected { reason: actual })) if actual == reason));
    }
    check_selection(peer, &chat.id, "worker", None)?;
    assert!(matches!(
        peer.command(&Command::Shutdown { force: false })?,
        Reply::ShutdownBusy { active_tasks: 1 }
    ));
    Ok(())
}

fn check_selection(
    client: &mut LocalHistoryClient,
    id: &str,
    selected: &str,
    planner: Option<bool>,
) -> Test {
    let Reply::Sessions { sessions, .. } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("sessions")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, id);
    assert!(sessions[0].model == Some(model(selected)));
    assert_eq!(sessions[0].planner, planner);
    Ok(())
}

#[test]
fn competing_client_cannot_displace_generation_approval_or_compaction() -> Test {
    let mut chat = Chat::open()?;
    let mut peer = LocalHistoryClient::connect(chat.server.endpoint())?;
    chat.accept(chat.select("worker"))?;
    let file = chat.dir.path().join("project/scratch.txt");
    fs::write(&file, "待审批")?;
    // The target directory is nested inside a Git checkout. Give the
    // disposable project its own root so the daemon can isolate the edit.
    for args in [
        &["init", "-q"][..],
        &["add", "--", "scratch.txt"],
        &["commit", "--no-gpg-sign", "-qm", "fixture"],
    ] {
        let status = std::process::Command::new("git")
            .current_dir(chat.dir.path().join("project"))
            .args(["--git-dir=.git", "--work-tree=."])
            .env_remove("GIT_INDEX_FILE")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@local.invalid",
            ])
            .args(args)
            .status()?;
        assert!(status.success());
    }
    chat.send("edit", "删除临时文件")?;
    let (stream, _) = chat.request("worker")?;
    check_busy(&mut peer, &chat, false)?;
    call(stream, "delete_file", "scratch.txt")?;
    let mut ticket = None;
    chat.until("edit", |event| {
        if let Payload::ApprovalRequested {
            request_id,
            call_id,
            operation,
            target,
            ..
        } = event
        {
            assert!(ticket.is_none(), "duplicate approval");
            assert_eq!(call_id, "tool-1");
            assert_eq!(operation, "delete_file");
            let target = PathBuf::from(target);
            assert!(target.ends_with("scratch.txt"));
            ticket = Some((request_id.clone(), target));
        }
        // The request and the transition are separate journal entries.
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::AwaitingApproval
            }
        )
    })?;
    let (request_id, isolated) = ticket.expect("approval");
    check_busy(&mut peer, &chat, false)?;
    assert_ne!(isolated.canonicalize()?, file.canonicalize()?);
    assert_eq!(fs::read_to_string(&isolated)?, "待审批");
    chat.accept(Command::Control {
        session_id: chat.id.clone(),
        command: BackendControl::Reply {
            task_id: "edit".into(),
            request_id: request_id.clone(),
            approved: true,
        },
    })?;
    chat.until("edit", |event| {
        if let Payload::ApprovalResolved {
            request_id: id,
            approved,
        } = event
        {
            assert_eq!(id, &request_id);
            assert!(*approved);
            return true;
        }
        false
    })?;
    chat.finish("edit", "worker", "已完成删除")?;
    assert!(!isolated.try_exists()?);
    assert_eq!(fs::read_to_string(file)?, "待审批");

    let (stream, body) = chat.compact()?;
    check_summary(&body, "", 1, "删除临时文件", "已完成删除")?;
    check_busy(&mut peer, &chat, true)?;
    chat.finish_compaction(stream, "删除已获批准")?;
    let records = ledger(&mut peer, &chat.id)?;
    assert_eq!(records.len(), 3);
    assert_eq!(records[0].usage.role, ModelRole::Executor);
    assert_eq!(records[1].usage.role, ModelRole::Executor);
    assert_eq!(records[2].usage.role, ModelRole::Summarizer);
    assert_eq!(History::open(&chat.store())?.last_turn(&chat.id)?, 1);
    for command in [
        chat.select("unpriced"),
        Command::SelectPlanner {
            session_id: chat.id.clone(),
            enabled: true,
        },
    ] {
        assert!(matches!(peer.command(&command)?, Reply::Accepted {}));
    }
    check_selection(&mut chat.client, &chat.id, "unpriced", Some(true))?;
    drop(peer);
    chat.close()
}

#[test]
fn tool_excerpt_is_bounded_but_reopened_artifact_is_byte_exact() -> Test {
    let mut chat = Chat::open()?;
    let original = format!(
        "首行🚀\r\n{}仅存历史的中段\r\n{}末行🧭\r\n",
        "汉字🚀\r\n".repeat(6000),
        "🧭中文\r\n".repeat(6000)
    );
    let path = chat.dir.path().join("project/data.txt");
    fs::write(&path, &original)?;
    chat.accept(Command::SelectMode {
        session_id: chat.id.clone(),
        mode: flint_protocol::AgentMode::Ask,
    })?;
    chat.send("read", "读取全文")?;
    let (stream, _) = chat.request("worker")?;
    call(stream, "read_file", "data.txt")?;
    let body = chat.finish("read", "worker", "读取完毕")?;
    let tool = body["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("result");
    assert_eq!(tool["role"], "tool");
    let text = tool["content"].as_str().expect("tool excerpt");
    assert!(text.len() < 2400);
    assert!(!text.contains("仅存历史的中段"));
    let (header, text) = text.split_once('\n').expect("artifact reference");
    let expected_hash = blake3::hash(original.as_bytes());
    assert!(header.starts_with(&format!(
        "[Output stored: {expected_hash}, {} bytes.",
        original.len()
    )));
    let (head, rest) = text.split_once("\n[Truncated ").expect("truncation marker");
    let (marker, tail) = rest.split_once("]\n").expect("end of marker");
    assert!(head.starts_with("首行🚀\r\n") && original.starts_with(head));
    assert!(tail.ends_with("末行🧭\r\n") && original.ends_with(tail));
    let omitted = original.len() - head.len() - tail.len();
    let last = original.lines().count();
    let first_tail = last - tail.lines().count() + 1;
    assert!(marker.starts_with(&format!(
        "{omitted} bytes. Retained output lines 1-{} and {first_tail}-{last}.",
        head.lines().count()
    )));

    fs::remove_file(path)?;
    let mut chat = chat.restart()?;
    let read = |offset| Command::ReadArtifact {
        session_id: chat.id.clone(),
        turn_id: "read".into(),
        call_id: "tool-1".into(),
        offset,
    };
    // The SQLite row owns the verified blob. Neither the source file nor
    // the model's abbreviated copy can supply the missing middle on restart.
    let db = History::open(&chat.store())?;
    let Some(StoredText::External { hash, bytes, .. }) =
        db.chat_artifact(&chat.id, "read", "tool-1")?
    else {
        panic!("large artifact missing")
    };
    assert_eq!(hash, expected_hash);
    assert_eq!(bytes, original.len() as u64);
    drop(db);
    assert!(matches!(chat.client.command(&read(1)),
        Err(LocalIpcError::Backend(BackendError::Rejected {reason})) if reason.contains("UTF-8")));
    let mut restored = String::new();
    let mut pages = 0;
    loop {
        let Reply::ArtifactPage { text, next_offset } =
            chat.client.command(&read(restored.len() as u32))?
        else {
            panic!("artifact page")
        };
        assert!(!text.is_empty() && text.len() <= 16 * 1024);
        pages += 1;
        restored.push_str(&text);
        let Some(next) = next_offset else { break };
        assert_eq!(next as usize, restored.len());
        assert!(restored.len() < original.len());
        assert!(original.is_char_boundary(next as usize));
    }
    assert!(pages > 1);
    assert_eq!(restored.len(), original.len());
    assert!(restored == original, "artifact bytes changed");
    chat.close()
}
