//! BYOK Ask orchestration. The blocking owner drives only network futures on
//! Tokio. SQLite, the event sink and final publication all run outside Tokio.
mod host;
pub use host::{AskConfig, AskPricing, SessionBackend as ByokAskBackend};
pub(crate) use host::{Engine, Profile, Route, SessionBackend, TurnRoutes, cli_capabilities};

use crate::{ExecutionError, Result};
use flint_core::{
    AccountingError, ByokClient, ByokError, CancellationToken, ChatRequest, CostConversion,
    PreparedStep, PriceSnapshot, ProviderEvent, ToolConversation, calculate_cost_snapshot,
};
use flint_protocol::{Confidence, Payload, TaskState, Usage};
use flint_storage::{AskOutcome, AskState, AskWriter, UsageWrite};
use std::{path::PathBuf, time::Duration};
use tokio::time::Instant;

#[derive(Debug)]
pub struct AskRequest {
    pub store: PathBuf,
    pub session_id: String,
    pub task_id: String,
    pub turn_no: u32,
    pub user_text: String,
    pub chat: ChatRequest,
    pub timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AskReport {
    pub state: AskState,
    pub answer: Option<String>,
    pub usage_updates: u32,
}

#[derive(Clone)]
pub struct ByokAskRunner {
    client: ByokClient,
}

struct Meter<'a> {
    initial: Usage,
    terms: Option<(PriceSnapshot, &'a CostConversion)>,
}

impl<'a> Meter<'a> {
    fn prepare(
        chat: &ChatRequest,
        context_limit: Option<u32>,
        terms: Option<(PriceSnapshot, &'a CostConversion)>,
    ) -> std::result::Result<Self, AccountingError> {
        let mut initial = initial_usage(chat);
        initial.context_limit = context_limit;
        if let Some((prices, conversion)) = &terms {
            initial.cost = Some(calculate_cost_snapshot(&initial, prices, conversion)?);
        }
        Ok(Self { initial, terms })
    }

    fn measure(&self, usage: &mut Usage) -> std::result::Result<(), AccountingError> {
        usage.context_limit = self.initial.context_limit;
        if let Some((prices, conversion)) = &self.terms {
            match calculate_cost_snapshot(usage, prices, conversion) {
                Ok(cost) => usage.cost = Some(cost),
                Err(error) => {
                    // Keep actual token counts with the original unknown-cost quote.
                    // Arithmetic failure is not a free request or a successful turn.
                    usage.cost = self.initial.cost.clone();
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

struct Admitted<'a> {
    writer: AskWriter<'a>,
    meter: &'a Meter<'a>,
}

// Keep provider bodies, request parameters and transport diagnostics off the wire.
fn failure_outcome(error: &ExecutionError) -> AskOutcome<'static> {
    let ExecutionError::Byok(error) = error else {
        return AskOutcome::Failed;
    };
    let mut diagnostic = "ask_failed";
    let (message, retryable) = match error {
        ByokError::HttpStatus { status, retryable } => {
            (format!("模型服务返回 HTTP {status}。"), *retryable)
        }
        ByokError::ProviderError { code, retryable } => {
            let msg = match code.as_str() {
                "cli_approval_denied" => {
                    diagnostic = "cli_approval_denied";
                    "未批准启动本地 CLI，本轮已停止。"
                }
                "cli_engine_failed" => {
                    diagnostic = "cli_engine_failed";
                    "本地 CLI 未获批准、程序核验失败或运行异常。请检查配置和本机登录状态。"
                }
                "cli_context_limit" => {
                    diagnostic = "cli_context_limit";
                    "本地 CLI 输入过长，请裁剪工具输出或缩短任务。"
                }
                "cli_invalid_reply" => {
                    diagnostic = "cli_invalid_reply";
                    "本地 CLI 返回了无效或未授权的工具请求，已停止本轮。"
                }
                "rate_limit_exceeded" => "模型服务触发限流，请稍后重试。",
                "overloaded_error" | "server_error" => "模型服务暂时繁忙或异常，请稍后重试。",
                "context_length_exceeded" => "上下文超过模型窗口上限，请裁剪工具输出或新开对话。",
                "insufficient_quota" => "模型账户余额或配额不足，请检查接口额度。",
                "response.incomplete" | "gemini.incomplete" => "模型输出未完整结束，请重试。",
                _ => "模型服务返回错误，请重试或检查模型与协议配置。",
            };
            (msg.into(), *retryable)
        }
        ByokError::Transport => ("模型连接失败或响应传输中断。".into(), true),
        ByokError::TimedOut => return AskOutcome::TimedOut,
        ByokError::InvalidField(_) => (
            "模型请求参数或响应字段无效，请检查协议与模型配置。".into(),
            false,
        ),
        ByokError::Sse(_) | ByokError::Json(_) => ("模型返回的流式数据格式无效。".into(), false),
        ByokError::EventBurst => ("模型响应超出处理上限。".into(), false),
        ByokError::Incomplete => ("模型响应未正常结束。".into(), true),
        ByokError::Cancelled => return AskOutcome::Cancelled,
        ByokError::BudgetExceeded => return AskOutcome::BudgetExceeded,
    };
    AskOutcome::FailedWith {
        code: diagnostic,
        message,
        retryable,
    }
}

impl ByokAskRunner {
    pub fn new(client: ByokClient) -> Self {
        Self { client }
    }

    /// Synchronous trusted-host entry point. A callback cannot change the request.
    pub fn run<F>(
        &self,
        request: AskRequest,
        cancellation: CancellationToken,
        emit: F,
    ) -> Result<AskReport>
    where
        F: FnMut(Payload) -> Result<()> + Send,
    {
        if cancellation.is_cancelled() {
            return Err(ByokError::Cancelled.into());
        }
        crate::run_headless(&request.store, |owner| {
            let meter = Meter::prepare(&request.chat, None, None)?;
            let writer = owner.history.start_ask(
                &request.session_id,
                &request.task_id,
                request.turn_no,
                &request.user_text,
                &meter.initial,
                crate::now_ms()?,
            )?;
            self.run_admitted(
                Admitted {
                    writer,
                    meter: &meter,
                },
                request
                    .chat
                    .prepare_step(&ToolConversation::new(request.chat.format), None, false),
                request.timeout,
                cancellation,
                emit,
                || Ok(()),
            )
        })
    }

    fn run_admitted(
        &self,
        admitted: Admitted<'_>,
        prepared: std::result::Result<PreparedStep<'_>, ByokError>,
        timeout: Duration,
        cancellation: CancellationToken,
        mut emit: impl FnMut(Payload) -> Result<()>,
        seal: impl FnOnce() -> Result<()>,
    ) -> Result<AskReport> {
        let Admitted { mut writer, meter } = admitted;
        let mut progress = Progress::default();
        let result = emit(Payload::TaskStateChanged {
            state: TaskState::Running,
        })
        .and_then(|()| {
            self.consume(
                prepared?,
                timeout,
                &cancellation,
                &mut progress,
                |mut event| {
                    let measurement = if let Payload::UsageUpdated { usage } = &mut event {
                        let result = meter.measure(usage);
                        if writer.record_usage(usage)? == UsageWrite::Duplicate {
                            result?;
                            return Ok(false);
                        }
                        result
                    } else {
                        if writer.first_sequence().is_some() {
                            writer.record_delta(&event)?;
                        }
                        Ok(())
                    };
                    emit(event)?;
                    measurement?;
                    Ok(true)
                },
            )
        });
        // The host closes cancellation admission before checking the final token.
        seal()?;
        let (state, failure) = match result {
            Err(ExecutionError::Byok(ByokError::Cancelled)) => (AskState::Cancelled, None),
            Err(error) => (AskState::Failed, Some(error)),
            Ok(_) if cancellation.is_cancelled() => (AskState::Cancelled, None),
            Ok(state) => (state, None),
        };
        let outcome = match state {
            AskState::Answered => AskOutcome::Answered(&progress.answer),
            AskState::Cancelled => AskOutcome::Cancelled,
            AskState::TimedOut => AskOutcome::TimedOut,
            AskState::Failed => failure.as_ref().map_or(AskOutcome::Failed, failure_outcome),
            AskState::Streaming | AskState::Interrupted => return Err(ExecutionError::State),
        };
        let mut diagnostic = match &outcome {
            AskOutcome::FailedWith {
                code,
                message,
                retryable,
            } => Some(Payload::Error {
                code: (*code).into(),
                message: message.clone(),
                retryable: *retryable,
            }),
            _ => None,
        };
        writer.finish(outcome, crate::now_ms()?)?;
        for payload in state.status_events() {
            if matches!(payload, Payload::Error { .. }) {
                emit(diagnostic.take().unwrap_or(payload))?;
            } else {
                emit(payload)?;
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(AskReport {
            answer: (state == AskState::Answered).then_some(progress.answer),
            state,
            usage_updates: progress.usage_updates,
        })
    }

    fn consume(
        &self,
        prepared: PreparedStep<'_>,
        timeout: Duration,
        cancellation: &CancellationToken,
        progress: &mut Progress,
        mut emit: impl FnMut(Payload) -> Result<bool>,
    ) -> Result<AskState> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .max_blocking_threads(1)
            .build()?;
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(ExecutionError::State)?;
        if Instant::now() >= deadline {
            return Ok(AskState::TimedOut);
        }
        let opening = prepared.open_with_retry(&self.client, cancellation.clone());
        let mut stream =
            match runtime.block_on(async { tokio::time::timeout_at(deadline, opening).await }) {
                Ok(result) => result?,
                Err(_) => return Ok(AskState::TimedOut),
            };
        loop {
            if cancellation.is_cancelled() {
                return Ok(AskState::Cancelled);
            }
            if Instant::now() >= deadline {
                return Ok(AskState::TimedOut);
            }
            let next = runtime
                .block_on(async { tokio::time::timeout_at(deadline, stream.next_event()).await });
            let event = match next {
                Ok(result) => result?.ok_or(ByokError::Incomplete)?,
                Err(_) => return Ok(AskState::TimedOut),
            };
            let answer_text = matches!(event, ProviderEvent::TextDelta(_));
            match event {
                ProviderEvent::TextDelta(text) | ProviderEvent::ThinkingDelta(text) => {
                    progress.bytes = progress.bytes.saturating_add(text.len());
                    if progress.bytes > MAX_OUTPUT_BYTES {
                        return Ok(AskState::Failed);
                    }
                    if answer_text {
                        progress.answer.push_str(&text);
                        emit(Payload::TextDelta { text })?;
                    } else {
                        emit(Payload::ThinkingDelta { text })?;
                    }
                }
                ProviderEvent::Usage(usage) => {
                    if emit(Payload::UsageUpdated { usage })? {
                        progress.usage_updates = progress.usage_updates.saturating_add(1);
                    }
                }
                ProviderEvent::Finished { .. } => {
                    return Ok(if progress.answer.trim().is_empty() {
                        AskState::Failed
                    } else {
                        AskState::Answered
                    });
                }
                ProviderEvent::ToolRound(_) | ProviderEvent::Error { .. } => {
                    return Ok(AskState::Failed);
                }
            }
        }
    }
}

// Provider token limits alone cannot bound memory for an untrusted byte stream.
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Progress {
    answer: String,
    bytes: usize,
    usage_updates: u32,
}

fn initial_usage(request: &ChatRequest) -> Usage {
    Usage {
        request_id: request.request_id.clone(),
        provider: request.provider.clone(),
        model: request.model.clone(),
        role: request.role.clone(),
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
    }
}
