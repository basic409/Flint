//! One unpriced, local question per approved process. Only the session owner
//! allocates event identities, resolves approvals and decides the outcome.
use super::*;
use crate::now_ms;
use flint_core::{
    CheckCommand, CheckResult, HookLimits, HookOutcome, NativeToolCancellationToken, PinnedCli,
    StopHook, StopHookError, StopHookRunContext, StopHookRunIdentity, StopHookRunner,
};
use flint_protocol::{Confidence, Payload, TaskState, Usage};
use flint_storage::{
    AskOutcome, History, PermissionRequestRecord, PermissionRequestState, PermissionRevocation,
};
use std::time::Instant;

mod engines;
pub(crate) mod parsers;
mod review;
pub(super) mod routed;

pub(super) enum Driver {
    Registered(Adapter),
    Profile {
        profile: flint_protocol::CliEngineProfile,
        digest: [u8; 32],
    },
}

pub(super) struct Adapter {
    pub directory: PathBuf,
    pub digest: [u8; 32],
    pub kind: flint_storage::CliAdapter,
}

struct Launch {
    program: PinnedCli,
    review: Option<review::Review>,
}

enum Completion {
    Answer(String),
    Denied,
    TimedOut,
    Failed,
}

pub(crate) fn capabilities() -> BackendCapabilities {
    BackendCapabilities {
        kind: EngineKind::Cli,
        modes: vec![AgentMode::Ask],
        can_pause: false,
        can_resume: false,
        can_intercept_effects: false,
    }
}

pub(super) fn run(
    owner: &mut ExecutionWorker,
    job: Job,
    slot: &Slot,
    notify: &watch::Sender<Option<u64>>,
    desktop: DesktopTurn<'_>,
    driver: &Driver,
    constraints: &str,
) -> Result<()> {
    let Job {
        mut task,
        cancellation,
        admitted,
        approval,
        ..
    } = job;
    let mut allowance = summary::Allowance::new(Duration::from_secs(180));
    let usage = Usage {
        request_id: format!(
            "cli:{}:{}:{}",
            task.session_id.len(),
            task.session_id,
            task.turn_id
        ),
        provider: "local-cli".into(),
        model: match driver {
            Driver::Profile { profile, .. } => profile.id.clone(),
            Driver::Registered(adapter) => match &adapter.kind {
                flint_storage::CliAdapter::Ask => "flint-ask".into(),
                flint_storage::CliAdapter::Review => "flint-review".into(),
                flint_storage::CliAdapter::CodexLocal { model, .. } => model.to_owned(),
            },
        },
        role: ModelRole::Executor,
        confidence: Confidence::Unknown,
        input_tokens: None,
        output_tokens: None,
        reasoning_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        uncached_tokens: None,
        context_used: None,
        context_limit: None,
        cost: None,
    };
    let seal = || -> Result<()> {
        slot.lock()
            .map_err(|_| ExecutionError::Worker)?
            .take()
            .ok_or(ExecutionError::State)?;
        Ok(())
    };
    let mut writer = match owner.history.start_streamed_ask(
        &task.session_id,
        &task.task_id,
        &task.turn_id,
        &task.prompt,
        &usage,
        now_ms()?,
    ) {
        Ok(writer) => writer,
        Err(error) => {
            seal()?;
            let reason = match error {
                HistoryError::Invalid(_) | HistoryError::UsageIdentity => rejected(),
                _ => unavailable(),
            };
            drop(admitted.send(Err(reason)));
            return Ok(());
        }
    };
    let first = writer.first_sequence().ok_or(ExecutionError::State)?;
    drop(admitted.send(Ok(first)));
    let mut channel = harness::Approval {
        inbox: &approval,
        cancellation: &cancellation,
        writer: &mut writer,
        notify,
    };
    channel.publish(Payload::UsageUpdated {
        usage: Box::new(usage.clone()),
    })?;
    let root = desktop.workspace.unwrap_or(&owner.store);
    let deadline = allowance.deadline;
    let mut audit = History::open(&owner.store)?;
    // Pin and approve the actual expanded question, retaining the draft in history.
    task.prompt.push_str(constraints);
    let reserved = allowance.budget.reserve(
        None,
        task.prompt.len(),
        flint_cli_host::ask::MAX_ANSWER as u32,
    )?;
    let launch = if !reserved {
        None
    } else {
        match driver {
            Driver::Profile { profile, digest } => PinnedCli::pin_profile(
                root,
                profile,
                *digest,
                &task.prompt,
                cancellation.native(),
                deadline,
            )
            .ok()
            .map(|program| Launch {
                program,
                review: None,
            }),
            Driver::Registered(adapter) if adapter.kind.worktree() => review::prepare(
                &mut channel,
                &mut audit,
                &task,
                adapter,
                root,
                &owner.store,
                deadline,
            )?,
            Driver::Registered(adapter) => PinnedCli::pin(
                root,
                &adapter.directory,
                adapter.digest,
                &task.prompt,
                cancellation.native(),
                deadline,
            )
            .ok()
            .map(|program| Launch {
                program,
                review: None,
            }),
        }
    };
    let mut bytes = 0;
    let stream = match driver {
        Driver::Profile { profile, digest } => Some(engines::Stream::new(
            profile.kind,
            usage.clone(),
            *digest,
            &mut bytes,
        )),
        Driver::Registered(_) => None,
    };
    let result = match launch {
        Some(launch) if !cancellation.is_cancelled() && Instant::now() < deadline => invoke(
            &mut channel,
            &mut audit,
            &task,
            (launch, stream),
            desktop.output,
            deadline,
            &owner.store,
        )?,
        _ => Completion::Failed,
    };
    seal()?;
    let outcome = if cancellation.is_cancelled() {
        AskOutcome::Cancelled
    } else if !reserved || !allowance.budget.settle(None)? {
        AskOutcome::BudgetExceeded
    } else if Instant::now() >= deadline || matches!(result, Completion::TimedOut) {
        AskOutcome::TimedOut
    } else if let Completion::Answer(text) = &result {
        let mut remaining = if matches!(driver, Driver::Registered(_)) {
            text.as_str()
        } else {
            ""
        };
        while !remaining.is_empty() {
            let (part, tail) = remaining.split_at(remaining.floor_char_boundary(8192));
            channel.publish(Payload::TextDelta { text: part.into() })?;
            remaining = tail;
        }
        AskOutcome::Answered(text)
    } else if matches!(result, Completion::Denied) && matches!(driver, Driver::Profile { .. }) {
        AskOutcome::FailedWith {
            code: "cli_approval_denied",
            retryable: false,
            message: "未批准启动本地 CLI，本轮已停止。".into(),
        }
    } else {
        AskOutcome::FailedWith {
            code: "cli_ask_failed",
            retryable: false,
            message: match driver {
                Driver::Profile{..} => "本地 CLI 未获批准、程序核验失败或未返回有效回答。请检查安装版本和本机登录状态。",
                Driver::Registered(_) => "只读 CLI 未获批准、程序或工作树核验失败，或未返回有效回答。本轮已停止。",
            }.into(),
        }
    };
    writer.finish(outcome, now_ms()?)?;
    notify.send_replace(None);
    Ok(())
}

fn expiry_ms(now: u64, deadline: Instant) -> u64 {
    let remaining = deadline.saturating_duration_since(Instant::now());
    now.saturating_add(remaining.as_millis().max(1) as u64)
}

fn revoke(
    audit: &mut History,
    request: &PermissionRequestRecord,
    stop: &NativeToolCancellationToken,
) -> Result<()> {
    let now = now_ms()?;
    let reason = if stop.is_cancelled() {
        PermissionRevocation::Cancelled
    } else if now >= request.expires_at_ms {
        PermissionRevocation::Expired
    } else {
        PermissionRevocation::Invalidated
    };
    if !audit.revoke_permission_request(
        &request.request_id,
        &request.session_id,
        &request.task_id,
        reason,
        now,
    )? {
        return Err(ExecutionError::Approval);
    }
    Ok(())
}

fn invoke(
    channel: &mut harness::Approval<'_, '_>,
    audit: &mut History,
    task: &StartTask,
    (launch, stream): (Launch, Option<engines::Stream<'_>>),
    output: &Arc<flint_cli_host::Capture>,
    deadline: Instant,
    store: &Path,
) -> Result<Completion> {
    let Launch { program, review } = launch;
    let routed = stream
        .as_ref()
        .and_then(|s| s.routed.as_ref())
        .map(|r| r.call.clone());
    let call = match (&review, program.codex_route()) {
        (Some(_), Some(_)) => "cli-codex",
        (Some(_), None) => "cli-review",
        (None, None) if stream.is_some() => routed.as_deref().unwrap_or("cli-engine"),
        (None, None) => "cli-ask",
        (None, Some(_)) => return Err(ExecutionError::Workspace),
    };
    let check = program.check().clone();
    channel.publish(Payload::ToolStarted {
        call_id: call.into(),
        tool: check.id.clone(),
        detail: Some(check.program.clone()),
    })?;
    let now = now_ms()?;
    // The fixed command budget includes the entire approval wait.
    let expires = deadline.min(Instant::now() + HookLimits::default().per_command);
    let offline_risk = "外部程序以当前用户身份运行，无操作系统沙箱。仅批准已审查的离线只读程序。回答保存在本机，诊断输出可在终端查看，费用未知。";
    let (impact, risk) = match (&review, program.codex_route()) {
        (Some(review), Some((port, model))) => (
            review.codex_impact(port, model),
            "Codex 以当前用户身份执行。只批准已审阅的原生程序和可信的本机离线模型服务。该服务可记录或转发问题，请先核对监听端口。无操作系统级隔离保证，费用未知。"
        ),
        (Some(review),None) => (review.impact(), offline_risk),
        (None,_) if routed.is_some() => (
            format!("{}将通过标准输入接收任务、相关历史或摘要及工具结果。仅授权本次启动。", match stream.as_ref().map(|s| &s.usage.role) {
                Some(ModelRole::Planner) => "主力规划 CLI",
                Some(ModelRole::Summarizer) => "后台摘要 CLI",
                _ => "执行 CLI",
            }),
            "程序复用本机登录态，可联网并访问本机文件。Flint 无法拦截其内部操作，请核对程序和启动参数。"
        ),
        (None,_) if stream.is_some() => (
            "仅通过标准输入发送本轮问题。程序可使用本机登录态，回答和用量会保存在本机。".into(),
            "程序以当前用户身份运行，可联网并访问本机文件。Flint 无法拦截其内部操作，请核对程序和启动参数。"
        ),
        (None,_) => (
            "启动一次已登记的只读 CLI。无命令行参数，仅向标准输入发送本轮问题，不传历史、工作区路径或厂商密钥。".into(),
            offline_risk,
        ),
    };
    let request = PermissionRequestRecord {
        request_id: format!("{}:{}:{call}", task.session_id, task.task_id),
        session_id: task.session_id.clone(),
        task_id: task.task_id.clone(),
        turn_id: task.turn_id.clone(),
        operation_fingerprint: program.fingerprint(),
        operation: check.id.clone(),
        target: check.program.clone(),
        arguments: check.args.clone(),
        impact,
        risk: risk.into(),
        created_at_ms: now,
        expires_at_ms: expiry_ms(now, expires),
        state: PermissionRequestState::Pending,
        resolved_at_ms: None,
        consumed_at_ms: None,
    };
    let approved = channel.confirm(audit, call, &request, TaskState::AwaitingApproval, expires)?;
    let stop = channel.cancellation.native().clone();
    let mut runner = Invocation {
        stream,
        program: approved.then_some(program),
        review,
        task,
        call,
        request: &request,
        channel,
        output,
        answer: None,
        consumed: false,
        deadline: expires,
        store,
    };
    let limits = HookLimits {
        total: expires
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
        ..HookLimits::default()
    };
    let outcome = StopHook::new(vec![check], limits)?.run_persisted(
        &mut runner,
        audit,
        &StopHookRunIdentity {
            run_id: if routed.is_some() {
                request.request_id.clone()
            } else {
                format!("{}:{}", task.session_id, task.task_id)
            },
            session_id: task.session_id.clone(),
            task_id: task.task_id.clone(),
            turn_id: task.turn_id.clone(),
        },
        StopHookRunContext {
            cancellation: &stop,
            estimated_cost_micros: None,
            repair_attempt: 0,
            repeated_error_count: 0,
        },
    );
    if !runner.consumed {
        if approved {
            revoke(audit, &request, &stop)?;
        }
        runner.channel.publish(Payload::ApprovalResolved {
            request_id: request.request_id.clone(),
            approved: false,
        })?;
    }
    if let Some(stream) = &mut runner.stream {
        stream.close_tools(runner.channel)?;
    }
    // The command limit includes the approval wait and can expire well
    // before the enclosing turn's deadline.
    let completion = match (outcome?, runner.answer) {
        (
            HookOutcome::TimedOut { .. }
            | HookOutcome::FailedCheck {
                result: CheckResult {
                    timed_out: true, ..
                },
            },
            _,
        ) => Completion::TimedOut,
        _ if Instant::now() >= expires => Completion::TimedOut,
        _ if stop.is_cancelled() => Completion::Failed,
        (HookOutcome::Passed { .. }, Some(answer)) => Completion::Answer(answer),
        _ if !approved => Completion::Denied,
        _ => Completion::Failed,
    };
    let passed = matches!(completion, Completion::Answer(_));
    runner.channel.writer.record_tool_result(
        call,
        passed,
        if passed {
            "回答已校验"
        } else {
            "未获得有效回答"
        },
    )?;
    runner.channel.notify.send_replace(None);
    Ok(completion)
}

struct Invocation<'a, 'b, 'w> {
    stream: Option<engines::Stream<'a>>,
    program: Option<PinnedCli>,
    review: Option<review::Review>,
    task: &'a StartTask,
    call: &'a str,
    request: &'a PermissionRequestRecord,
    channel: &'a mut harness::Approval<'b, 'w>,
    output: &'a Arc<flint_cli_host::Capture>,
    answer: Option<String>,
    consumed: bool,
    deadline: Instant,
    store: &'a Path,
}

impl flint_core::CliObserver for Invocation<'_, '_, '_> {
    fn consumed(&mut self) -> std::result::Result<(), StopHookError> {
        self.consumed = true;
        let state = self
            .stream
            .as_mut()
            .and_then(|stream| stream.routed.as_mut())
            .map_or(TaskState::Running, |route| {
                std::mem::replace(&mut route.phase, TaskState::Running)
            });
        self.channel
            .publish(Payload::ApprovalResolved {
                request_id: self.request.request_id.clone(),
                approved: true,
            })
            .and_then(|()| self.channel.publish(Payload::TaskStateChanged { state }))
            .map_err(|_| StopHookError::Runner("CLI authorization publication failed".into()))?;
        self.output
            .line(&format!("── {} ──", self.call))
            .map_err(|_| StopHookError::Runner("CLI display unavailable".into()))
    }
    fn stdout(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.stream
            .as_mut()
            .ok_or(std::io::ErrorKind::InvalidInput)?
            .push(self.channel, bytes, self.deadline)
    }
    fn display_stderr(&mut self, len: usize) -> std::io::Result<bool> {
        self.stream
            .as_mut()
            .ok_or(std::io::ErrorKind::InvalidInput)?
            .display_stderr(len)
    }
    fn finish(&mut self) -> std::io::Result<String> {
        self.stream
            .as_mut()
            .ok_or(std::io::ErrorKind::InvalidInput)?
            .finish(self.channel, self.deadline)
    }
}

impl StopHookRunner for Invocation<'_, '_, '_> {
    fn run(
        &mut self,
        check: &CheckCommand,
        timeout: Duration,
        stop: &NativeToolCancellationToken,
    ) -> std::result::Result<CheckResult, StopHookError> {
        let blocked = |summary: &str| CheckResult {
            check_id: check.id.clone(),
            exit_code: None,
            timed_out: false,
            cancelled: stop.is_cancelled(),
            summary: summary.into(),
        };
        let Some(program) = self.program.take().filter(|p| p.check() == check) else {
            return Ok(blocked("CLI not approved"));
        };
        let deadline = self.deadline.min(Instant::now() + timeout);
        let sink = Arc::clone(self.output);
        let mut db = History::open(self.store)?;
        if let Some(stream) = &self.stream
            && !stream.still_selected(&db, &self.task.session_id, check)?
        {
            return Ok(blocked("CLI selection changed before launch"));
        }
        let _guards = match self.review.as_ref() {
            Some(review) => match review.lock(self.store, &db, self.task, stop) {
                Ok(locks) => Some(locks),
                Err(_) => return Ok(blocked("CLI worktree changed before launch")),
            },
            None => None,
        };
        let keys = self
            .stream
            .as_ref()
            .and_then(|s| s.routed.as_ref())
            .map(|r| r.keys.clone())
            .unwrap_or_default();
        let hidden = Mutex::new(false);
        let (result, answer) =
            program.launch_observed(&mut db, self.request, deadline, stop, self, move |line| {
                let mut state = hidden
                    .lock()
                    .map_err(|_| std::io::Error::other("CLI display unavailable"))?;
                sink.line(&crate::desktop::redact_chunk(line, &keys, &mut state))
            })?;
        self.channel
            .publish(Payload::TaskStateChanged {
                state: TaskState::Verifying,
            })
            .map_err(|_| StopHookError::Runner("CLI verification publication failed".into()))?;
        if answer.is_some()
            && self
                .review
                .as_ref()
                .is_some_and(|review| review.reopen(self.store, &db, self.task, stop).is_err())
        {
            return Ok(blocked("CLI worktree changed during execution"));
        }
        self.answer = answer;
        Ok(result)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[test]
    fn backend_rejects_elevated_modes_and_replays_failure_after_reader_detaches() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = temp.path().join("project");
        std::fs::create_dir(&project)?;
        let owner = ExecutionWorker::acquire(&temp.path().join("store"))?;
        owner.history.init_desktop()?;
        owner.history.create_chat()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let (capture, terminal) = flint_cli_host::terminal();
            let host = SessionBackend::open_chat(
                &owner,
                "chat-1",
                Engine::Cli {
                    directory: temp.path().join("missing"),
                    digest: [0; 32],
                    kind: flint_storage::CliAdapter::Ask,
                },
                Some(project.canonicalize()?),
                capture,
            )
            .await?;
            let backend: &dyn AgentBackend = &host;
            assert_eq!(backend.capabilities(), capabilities());
            let task = |mode| StartTask {
                session_id: "chat-1".into(),
                task_id: "task".into(),
                turn_id: "turn".into(),
                mode,
                prompt: "question".into(),
            };
            for mode in [AgentMode::Plan, AgentMode::SandboxAuto] {
                assert!(matches!(
                    backend.start(task(mode)).await,
                    Err(BackendError::Unsupported { .. })
                ));
            }
            let mut stream = backend.start(task(AgentMode::Ask)).await.expect("accepted");
            let first = stream
                .next()
                .await
                .expect("first event")
                .expect("valid event");
            assert_eq!(first.sequence.0, 1);
            drop(stream);
            let cursor = |session: &str| SessionCursor {
                session_id: session.into(),
                after: Some(first.sequence),
            };
            assert!(matches!(
                backend.subscribe(cursor("chat-2")).await,
                Err(BackendError::Rejected { .. })
            ));
            let mut replay = backend
                .subscribe(cursor("chat-1"))
                .await
                .expect("resume log");
            host.shutdown().await?;
            let mut after = first.sequence.0;
            let mut failed = false;
            while let Some(item) = replay.next().await {
                let event = item.expect("event");
                assert_eq!(event.sequence.0, after + 1);
                assert!(!failed);
                after += 1;
                assert!(!matches!(
                    event.payload,
                    Payload::TextDelta { .. } | Payload::ApprovalRequested { .. }
                ));
                failed = matches!(
                    event.payload,
                    Payload::TaskStateChanged {
                        state: TaskState::Failed
                    }
                );
            }
            assert!(failed);
            assert_eq!(terminal.end()?, 0);
            Ok(())
        })
    }
}
