use crate::sse::{SseDecoder, SseError, SseFrame};
use flint_protocol::{Confidence, ModelRole, ReasoningEffort, Usage};
use serde_json::Value;
use std::sync::OnceLock;
use thiserror::Error;
use tokio::sync::broadcast;
mod health;
mod streams;

static HEALTH: OnceLock<broadcast::Sender<(ProviderFormat, Value)>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFormat {
    OpenAiCompatible,
    Anthropic,
    OpenAiResponses,
    Gemini,
}

#[derive(Debug, Clone)]
pub struct StreamMetadata {
    pub request_id: String,
    pub provider: String,
    pub model: String,
    pub role: ModelRole,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProviderEvent {
    ToolRound(crate::ToolRound),
    TextDelta(String),
    ThinkingDelta(String),
    Usage(Box<Usage>),
    Finished {
        reason: Option<String>,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ByokError {
    #[error(transparent)]
    Sse(#[from] SseError),
    #[error("provider returned invalid JSON: {0}")]
    Json(String),
    #[error("provider returned an invalid field: {0}")]
    InvalidField(String),
    #[error("provider stream ended before its terminal event")]
    Incomplete,
    #[error("stream cancelled")]
    Cancelled,
    #[error("turn budget exceeded")]
    BudgetExceeded,
    #[error("HTTP request transport failed")]
    Transport,
    #[error("provider request timed out")]
    TimedOut,
    #[error("HTTP {status}，{}", crate::retry::status_diagnostic(*.status))]
    HttpStatus { status: u16, retryable: bool },
    #[error("{}", provider_diagnostic(.code).1)]
    ProviderError { code: String, retryable: bool },
    #[error("provider emitted too many events in one network chunk")]
    EventBurst,
}

#[derive(Default)]
struct UsageState {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    reasoning_tokens: Option<u32>,
    cache_read_tokens: Option<u32>,
    cache_write_tokens: Option<u32>,
    uncached_tokens: Option<u32>,
}

impl UsageState {
    fn snapshot(&self, metadata: &StreamMetadata) -> Usage {
        Usage {
            request_id: metadata.request_id.clone(),
            provider: metadata.provider.clone(),
            model: metadata.model.clone(),
            role: metadata.role.clone(),
            confidence: Confidence::Reported,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            reasoning_tokens: self.reasoning_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            uncached_tokens: self.uncached_tokens,
            context_used: self.input_tokens,
            context_limit: None,
            cost: None,
        }
    }

    fn recompute_uncached(&mut self) -> Result<(), ByokError> {
        if let (Some(input), Some(cached)) = (self.input_tokens, self.cache_read_tokens) {
            self.uncached_tokens = Some(input.checked_sub(cached).ok_or_else(|| {
                ByokError::InvalidField("cache read tokens exceed input tokens".into())
            })?);
        }
        Ok(())
    }

    fn recompute_anthropic_input(&mut self) -> Result<(), ByokError> {
        if let (Some(uncached), Some(cache_read), Some(cache_write)) = (
            self.uncached_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ) {
            self.input_tokens = Some(
                uncached
                    .checked_add(cache_read)
                    .and_then(|value| value.checked_add(cache_write))
                    .ok_or_else(|| ByokError::InvalidField("normalized input tokens".into()))?,
            );
        }
        Ok(())
    }
}

pub struct ByokSseDecoder {
    framing: SseDecoder,
    format: ProviderFormat,
    metadata: StreamMetadata,
    usage: UsageState,
    health: health::PassiveHealthObserver,
    gemini_candidates: Option<u32>,
    calls: crate::conversation::Fragments,
    finish_reason: Option<String>,
    output_started: bool,
    cancelled: bool,
    pub(crate) terminal: bool,
}

impl ByokSseDecoder {
    pub fn new(format: ProviderFormat, metadata: StreamMetadata) -> Self {
        Self {
            framing: SseDecoder::new(8 * 1024 * 1024),
            format,
            metadata,
            usage: UsageState::default(),
            health: Default::default(),
            gemini_candidates: None,
            calls: Default::default(),
            finish_reason: None,
            output_started: false,
            cancelled: false,
            terminal: false,
        }
    }

    /// Supply the actual request setting, never an effort claimed by a response.
    /// Without it the decoder makes no inference about reasoning depth.
    pub fn with_reasoning_effort(mut self, effort: Option<ReasoningEffort>) -> Self {
        self.health.set_effort(effort);
        self
    }

    /// Subscribe before decoding to receive anonymous, process-local diagnostics
    /// for completed streams. Each contains a signal name and only the observed
    /// number or allowlisted model families where applicable.
    ///
    /// - `TopPMismatch` compares a reported probability with the reference
    ///   value of 1 (tolerance 1e-6). Flint leaves sampling to the provider.
    /// - `ModelSubstituted` compares known families and tiers, ignoring snapshots.
    /// - `ReasoningCollapsed` requires high or xhigh effort, at least 500 output
    ///   tokens and an explicit zero in the final reasoning breakdown.
    ///
    /// Treat these as hints. Providers can omit metadata or use different defaults.
    /// No history is retained for new subscribers. Slow consumers may lag and
    /// lose signals without delaying SSE delivery or triggering a retry.
    pub fn subscribe_health() -> broadcast::Receiver<(ProviderFormat, Value)> {
        HEALTH.get_or_init(|| broadcast::channel(64).0).subscribe()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>, ByokError> {
        self.ensure_active()?;
        if self.terminal {
            return Ok(Vec::new());
        }
        let frames = self
            .framing
            .push(chunk)
            .inspect_err(|_| self.output_started = true)?;
        self.decode_frames(frames)
    }

    pub fn finish(&mut self) -> Result<Vec<ProviderEvent>, ByokError> {
        let events = self.finish_frames()?;
        if !self.terminal {
            return Err(ByokError::Incomplete);
        }
        Ok(events)
    }

    pub(crate) fn output_started(&self) -> bool {
        self.output_started || self.framing.has_pending_data()
    }

    // Let the HTTP consumer drain a final usage frame before reporting
    // a missing terminal event, even when the last blank line was lost.
    pub(crate) fn finish_frames(&mut self) -> Result<Vec<ProviderEvent>, ByokError> {
        self.ensure_active()?;
        if self.terminal {
            return Ok(Vec::new());
        }
        let frames = self
            .framing
            .finish()
            .inspect_err(|_| self.output_started = true)?;
        self.decode_frames(frames)
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn ensure_active(&self) -> Result<(), ByokError> {
        if self.cancelled {
            Err(ByokError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn decode_frames(&mut self, frames: Vec<SseFrame>) -> Result<Vec<ProviderEvent>, ByokError> {
        let mut events = Vec::new();
        let mut frames = frames.into_iter();
        while let Some(frame) = frames.next() {
            events.extend(self.decode_frame(frame)?);
            if matches!(
                events.last(),
                Some(ProviderEvent::Finished { .. } | ProviderEvent::Error { .. })
            ) {
                // Framing already consumed the entire chunk. Never replay if
                // a terminal error would hide a subsequent complete frame.
                self.output_started |= !frames.as_slice().is_empty();
                self.terminal = true;
                break;
            }
        }
        Ok(events)
    }

    fn terminal_events(&mut self) -> Result<Vec<ProviderEvent>, ByokError> {
        let mut events = Vec::new();
        let reason = self.finish_reason.take();
        if let Some(round) = self.calls.finish(self.format, reason.as_deref())? {
            events.push(ProviderEvent::ToolRound(round));
        }
        if let Some(channel) = HEALTH.get() {
            for diagnostic in self.health.diagnostics(&self.usage) {
                let _ = channel.send((self.format, diagnostic));
            }
        }
        events.push(ProviderEvent::Finished { reason });
        Ok(events)
    }

    fn decode_frame(&mut self, frame: SseFrame) -> Result<Vec<ProviderEvent>, ByokError> {
        if self.format == ProviderFormat::OpenAiCompatible && frame.data.trim() == "[DONE]" {
            self.output_started = true;
            return self.terminal_events();
        }
        if frame.data.trim().is_empty() {
            // At EOF even a truncated field name can dispatch an empty
            // frame. Keep the replay barrier after framing drains its buffer.
            self.output_started = true;
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(&frame.data).map_err(|error| {
            // A truncated JSON value at EOF may already contain output.
            self.output_started = true;
            ByokError::Json(error.to_string())
        })?;
        if HEALTH.get().is_some() {
            self.health
                .observe(self.format, &self.metadata.model, &value);
        }
        let decoded = match self.format {
            ProviderFormat::OpenAiCompatible => self.decode_openai(frame.event.as_deref(), &value),
            ProviderFormat::OpenAiResponses => {
                self.decode_responses(frame.event.as_deref(), &value)
            }
            ProviderFormat::Gemini => self.decode_gemini(&value),
            ProviderFormat::Anthropic => self.decode_anthropic(frame.event.as_deref(), &value),
        };
        // Tool arguments and other output can be buffered inside the decoder
        // long before a public event exists. Only a standalone error or a
        // heartbeat can still precede a safe replay.
        if !self.output_started {
            let event = frame.event.as_deref();
            let control_only = match decoded.as_deref() {
                Ok([ProviderEvent::Error { .. }]) => {
                    event.is_none_or(error_kind) && error_fields_only(&value)
                }
                Ok([]) if self.format == ProviderFormat::Anthropic => {
                    matches!(event, None | Some("ping"))
                        && value["type"] == "ping"
                        && value.as_object().is_some_and(|fields| fields.len() == 1)
                }
                _ => false,
            };
            self.output_started = !control_only;
        }
        decoded
    }

    fn decode_openai(
        &mut self,
        event: Option<&str>,
        value: &Value,
    ) -> Result<Vec<ProviderEvent>, ByokError> {
        let mut events = Vec::new();
        if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
            if !usage.is_object() {
                return Err(ByokError::InvalidField("usage".into()));
            }
            self.apply_openai_usage(usage)?;
            events.push(ProviderEvent::Usage(Box::new(
                self.usage.snapshot(&self.metadata),
            )));
        }
        if let Some(error) = provider_error(value) {
            events.push(error);
            return Ok(events);
        }
        let choices = value
            .get("choices")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                if event == Some("error") {
                    ByokError::InvalidField("OpenAI error event lacked an error object".into())
                } else {
                    ByokError::InvalidField("OpenAI event lacked choices".into())
                }
            })?;
        if let Some(choice) = choices.first() {
            if let Some(delta) = choice.get("delta") {
                self.calls.openai(delta)?;
                if let Some(text) = delta.get("content").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    events.push(ProviderEvent::TextDelta(text.to_owned()));
                }
                for key in ["reasoning_content", "reasoning"] {
                    if let Some(text) = delta.get(key).and_then(Value::as_str) {
                        if !text.is_empty() {
                            events.push(ProviderEvent::ThinkingDelta(text.to_owned()));
                        }
                        break;
                    }
                }
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                // A choice can stop before the final usage-only packet. Only [DONE]
                // terminates this stream, regardless of HTTP packet boundaries.
                self.finish_reason = Some(reason.to_owned());
            }
        }
        Ok(events)
    }

    fn decode_anthropic(
        &mut self,
        event: Option<&str>,
        value: &Value,
    ) -> Result<Vec<ProviderEvent>, ByokError> {
        if let Some(error) = provider_error(value) {
            return Ok(vec![error]);
        }
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .or(event)
            .unwrap_or_default();
        self.calls.anthropic(kind, value)?;
        match kind {
            "message_start" => {
                if let Some(usage) = value.pointer("/message/usage") {
                    self.apply_anthropic_usage(usage)?;
                    Ok(vec![ProviderEvent::Usage(Box::new(
                        self.usage.snapshot(&self.metadata),
                    ))])
                } else {
                    Ok(Vec::new())
                }
            }
            "content_block_delta" => {
                let delta = value
                    .get("delta")
                    .ok_or_else(|| ByokError::InvalidField("missing content delta".into()))?;
                match delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "text_delta" => Ok(delta
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(|text| vec![ProviderEvent::TextDelta(text.to_owned())])
                        .unwrap_or_default()),
                    "thinking_delta" => Ok(delta
                        .get("thinking")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(|text| vec![ProviderEvent::ThinkingDelta(text.to_owned())])
                        .unwrap_or_default()),
                    _ => Ok(Vec::new()),
                }
            }
            "message_delta" => {
                let mut events = Vec::new();
                if let Some(usage) = value.get("usage") {
                    self.apply_anthropic_usage(usage)?;
                    events.push(ProviderEvent::Usage(Box::new(
                        self.usage.snapshot(&self.metadata),
                    )));
                }
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.finish_reason = Some(reason.to_owned());
                }
                Ok(events)
            }
            "message_stop" => self.terminal_events(),
            "ping" | "content_block_start" | "content_block_stop" => Ok(Vec::new()),
            _ => Ok(Vec::new()),
        }
    }

    fn apply_openai_usage(&mut self, usage: &Value) -> Result<(), ByokError> {
        self.health.observe_usage(self.format, usage);
        if let Some(input) = optional_u32(usage, "prompt_tokens")? {
            self.usage.input_tokens = Some(input);
        }
        if let Some(output) = optional_u32(usage, "completion_tokens")? {
            self.usage.output_tokens = Some(output);
        }
        // Chat Completions charges cache creation as regular input. A missing
        // cache *read* breakdown remains unknown, including on partial frames.
        self.usage.cache_write_tokens = Some(0);
        let cached = match usage.get("prompt_tokens_details") {
            Some(details) => optional_u32(details, "cached_tokens")?,
            None => None,
        };
        if let Some(cache_read) = cached.or(optional_u32(usage, "prompt_cache_hit_tokens")?) {
            self.usage.cache_read_tokens = Some(cache_read);
        }
        if let Some(details) = usage.get("completion_tokens_details")
            && let Some(reasoning) = optional_u32(details, "reasoning_tokens")?
        {
            self.usage.reasoning_tokens = Some(reasoning);
        }
        self.usage.recompute_uncached()
    }

    fn apply_anthropic_usage(&mut self, usage: &Value) -> Result<(), ByokError> {
        self.health.observe_usage(self.format, usage);
        if let Some(value) = optional_u32(usage, "input_tokens")? {
            self.usage.uncached_tokens = Some(value);
        }
        if let Some(value) = optional_u32(usage, "output_tokens")? {
            self.usage.output_tokens = Some(value);
        }
        if let Some(value) = optional_u32(usage, "cache_read_input_tokens")? {
            self.usage.cache_read_tokens = Some(value);
        }
        if let Some(value) = optional_u32(usage, "cache_creation_input_tokens")? {
            self.usage.cache_write_tokens = Some(value);
        }
        self.usage.recompute_anthropic_input()
    }
}

fn optional_u32(value: &Value, key: &str) -> Result<Option<u32>, ByokError> {
    let Some(value) = value.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let number = value
        .as_u64()
        .ok_or_else(|| ByokError::InvalidField(key.into()))?;
    u32::try_from(number)
        .map(Some)
        .map_err(|_| ByokError::InvalidField(key.into()))
}

fn error_kind(kind: &str) -> bool {
    matches!(
        kind,
        "error" | "response.failed" | "response.incomplete" | "response.cancelled"
    )
}

// Decoders can prioritize an error over tool fragments, usage or text in
// the same frame. Only known control metadata is safe to replay.
fn error_fields_only(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let scalar = |v: &Value| !v.is_object() && !v.is_array();
    fields.iter().all(|(key, field)| {
        field.is_null()
            || match key.as_str() {
                "type" => field.as_str().is_some_and(error_kind),
                "response" => error_fields_only(field),
                "error" => field.as_object().is_some_and(|error| {
                    error.iter().all(|(key, value)| {
                        matches!(
                            key.as_str(),
                            "type" | "code" | "message" | "param" | "retryable"
                        ) && scalar(value)
                    })
                }),
                "choices" | "output" => field.as_array().is_some_and(Vec::is_empty),
                "code" | "message" | "param" | "retryable" | "model" | "top_p" | "id"
                | "object" | "status" | "created_at" | "sequence_number" => scalar(field),
                _ => false,
            }
    })
}

// Gateways can echo private headers in either the message or the code.
fn provider_diagnostic(raw: &str) -> (&str, &'static str) {
    if let Some(status) = crate::retry::provider_status(raw) {
        return (raw, crate::retry::status_diagnostic(status));
    }
    match raw {
        "context_length_exceeded" => (raw, "请求超出上下文窗口，请缩短输入。"),
        "insufficient_quota" => (raw, "账户额度不足，请检查余额和配额。"),
        "invalid_request_error" | "not_found_error" => {
            (raw, "模型请求失败，请检查模型和请求参数。")
        }
        _ => ("provider_error", "模型服务返回错误，请检查模型和协议配置。"),
    }
}

fn provider_error(value: &Value) -> Option<ProviderEvent> {
    let error = value.get("error")?;
    let (code, message) = provider_diagnostic(error_code(error).unwrap_or_default());
    let retryable = error["retryable"] == true
        && crate::retry::provider_status(code).is_some_and(crate::retry::transient_status);
    Some(ProviderEvent::Error {
        code: code.into(),
        message: message.into(),
        retryable,
    })
}

fn error_code(error: &Value) -> Option<&str> {
    let code = error["code"].as_str();
    let kind = error["type"].as_str();
    // Some gateways wrap a permanent cause in a generic transient category.
    [code, kind]
        .into_iter()
        .flatten()
        .find(|cause| {
            matches!(
                *cause,
                "context_length_exceeded"
                    | "insufficient_quota"
                    | "invalid_request_error"
                    | "authentication_error"
                    | "permission_error"
                    | "not_found_error"
            )
        })
        .or(code)
        .or(kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProviderFormat::{Anthropic, OpenAiCompatible, OpenAiResponses};

    fn decoder(format: ProviderFormat) -> ByokSseDecoder {
        ByokSseDecoder::new(
            format,
            StreamMetadata {
                request_id: "req".into(),
                provider: "test".into(),
                model: "model".into(),
                role: ModelRole::Executor,
            },
        )
    }

    #[test]
    fn buffered_tool_blocks_replay_at_every_chunk_boundary() -> Result<(), ByokError> {
        let data = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\"}}]}}]}\r\n\r\n",
            "data: {\"error\":{\"type\":\"overloaded_error\"}}\r\n\r\n",
        ).as_bytes();
        for split in 1..=data.len() {
            let mut stream = decoder(OpenAiCompatible);
            let mut events = stream.push(&data[..split])?;
            assert!(stream.output_started(), "prefix length {split}");
            events.extend(stream.push(&data[split..])?);
            assert!(matches!(events.as_slice(), [ProviderEvent::Error { .. }]));
            assert!(stream.output_started(), "after error at split {split}");
        }
        Ok(())
    }

    #[test]
    fn terminal_error_cannot_hide_an_already_received_frame() -> Result<(), ByokError> {
        let error = "data: {\"error\":{\"code\":\"server_error\"}}\n\n";
        for suffix in [
            "d",
            "data: {\"choices\":[{\"delta\":{\"content\":\"once\"}}]}\n\n",
            "data: {\"usage\":{\"completion_tokens\":1}}\n\n",
            "event: content_block_start\n\n",
        ] {
            let mut stream = decoder(OpenAiCompatible);
            let events = stream.push(format!("{error}{suffix}").as_bytes())?;
            assert!(matches!(events.as_slice(), [ProviderEvent::Error { .. }]));
            assert!(stream.output_started(), "{suffix}");
        }
        Ok(())
    }

    #[test]
    fn only_standalone_control_frames_allow_replay() -> Result<(), ByokError> {
        for (format, frame, started) in [
            (Anthropic, r#"data: {"type":"ping"}"#, false),
            (Anthropic, r#"data: {"type":"ping","message":"once"}"#, true),
            (
                OpenAiCompatible,
                r#"data: {"model":"m","top_p":1,"error":{"type":"server_error"}}"#,
                false,
            ),
            (
                OpenAiResponses,
                r#"data: {"type":"response.failed","response":{"output":[],"error":{"code":"server_error"}}}"#,
                false,
            ),
            (
                Anthropic,
                r#"data: {"type":"ping","message":{"content":[{"type":"tool_use"}]}}"#,
                true,
            ),
            (
                Anthropic,
                r#"data: {"type":"content_block_start","error":{"type":"overloaded_error"}}"#,
                true,
            ),
            (
                OpenAiResponses,
                r#"data: {"type":"response.function_call_arguments.done","error":{"code":"server_error"}}"#,
                true,
            ),
            (
                OpenAiCompatible,
                r#"data: {"error":{"type":"server_error"},"content":"once"}"#,
                true,
            ),
            (
                OpenAiCompatible,
                r#"data: {"error":{"type":"server_error"},"message":{"tool_calls":[{}]}}"#,
                true,
            ),
        ] {
            let mut stream = decoder(format);
            stream.push(format!("{frame}\n\n").as_bytes())?;
            assert_eq!(stream.output_started(), started, "{frame}");
        }
        let mut stream = decoder(Anthropic);
        stream.push(b"event: content_block_delta\ndata: {\"type\":\"ping\"}\n\n")?;
        assert!(stream.output_started());
        Ok(())
    }
}
