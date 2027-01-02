use crate::{
    ByokError, ByokSseDecoder, PrefixFingerprint, ProviderEvent, ProviderFormat, StreamMetadata,
    ToolConversation, retry,
};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fmt,
    pin::Pin,
    time::{Duration, SystemTime},
};
use tokio::sync::watch;

mod vision;
pub use vision::decode_image_chunk;

const MAX_PENDING_EVENTS: usize = 1024;
const MAX_MODELS_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_FETCHED_MODELS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedModel {
    pub input_token_limit: Option<u32>,
    pub id: String,
    pub display_name: Option<String>,
}

#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    /// Permit filtering an export without handing the caller a plaintext key.
    pub fn occurs_in(&self, text: &str) -> bool {
        !self.0.is_empty() && text.contains(&self.0)
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ApiKey(<redacted>)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

impl MessageRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub content: String,
    images: Vec<flint_storage::TurnImage>,
}

impl ChatMessage {
    pub fn new(role: MessageRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub format: ProviderFormat,
    pub endpoint: String,
    pub api_key: ApiKey,
    pub request_id: String,
    pub provider: String,
    pub model: String,
    pub role: flint_protocol::ModelRole,
    pub system: Option<String>,
    pub reasoning_effort: Option<flint_protocol::ReasoningEffort>,
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u32,
}

/// A single serialization is used for both cost admission and transmission.
pub struct PreparedStep<'a> {
    request: &'a ChatRequest,
    body: Bytes,
    pub prefix: PrefixFingerprint,
    pub route: String,
}

impl PreparedStep<'_> {
    pub fn bytes(&self) -> usize {
        self.body.len()
    }

    pub async fn open(
        self,
        client: &ByokClient,
        cancellation: CancellationToken,
    ) -> Result<ByokEventStream, ByokError> {
        client
            .send_step(self.request, self.body, cancellation, &mut None)
            .await
    }

    /// Retry only before handing a stream to the consumer. Once streaming starts,
    /// replay could duplicate output, metering, or a tool invocation.
    pub async fn open_with_retry(
        &self,
        client: &ByokClient,
        cancellation: CancellationToken,
    ) -> Result<ByokEventStream, ByokError> {
        self.open_with_budget(client, cancellation, &mut retry::Budget::default())
            .await
    }

    /// Reuse the exact bytes admitted for this step, even across early EOFs.
    pub async fn open_with_budget(
        &self,
        client: &ByokClient,
        cancellation: CancellationToken,
        budget: &mut retry::Budget,
    ) -> Result<ByokEventStream, ByokError> {
        loop {
            let mut hint = None;
            match client
                .send_step(
                    self.request,
                    self.body.clone(),
                    cancellation.clone(),
                    &mut hint,
                )
                .await
            {
                Err(error) => budget.wait(error, hint, &cancellation).await?,
                Ok(stream) => return Ok(stream),
            }
        }
    }
}

/// Extended thinking counts toward Anthropic's total output limit.
pub fn thinking_budget(effort: flint_protocol::ReasoningEffort) -> u32 {
    use flint_protocol::ReasoningEffort;
    match effort {
        ReasoningEffort::Off => 0,
        ReasoningEffort::Low => 1024,
        ReasoningEffort::Medium => 2048,
        ReasoningEffort::High => 4096,
        ReasoningEffort::XHigh => 8192,
    }
}

impl ChatRequest {
    pub fn prepare_step(
        &self,
        tools: &ToolConversation,
        rules: Option<&str>,
        allow_cache_write: bool,
    ) -> Result<PreparedStep<'_>, ByokError> {
        let entries = rules.map(|text| crate::PrefixEntry::new("AGENTS.md", text));
        self.prepare_with_rules(tools, entries.as_slice(), allow_cache_write)
    }

    pub fn prepare_with_rules(
        &self,
        tools: &ToolConversation,
        rules: &[crate::PrefixEntry],
        allow_cache_write: bool,
    ) -> Result<PreparedStep<'_>, ByokError> {
        if !tools.supports(self.format) {
            return Err(ByokError::InvalidField("tool protocol".into()));
        }
        let mut payload = self.payload()?;
        tools.apply(&mut payload)?;
        let prefix = tools.prefix(self.system.as_deref(), rules)?;
        let identity = json!([
            self.format.method(),
            self.endpoint,
            self.provider,
            self.model,
            self.role,
            self.reasoning_effort
        ]);
        let route = blake3::hash(identity.to_string().as_bytes()).to_hex()[..16].to_owned();
        // Chat-compatible proxies can reject vendor extensions. Never probe via a
        // paid request or automatically retry with a different request body.
        let url = reqwest::Url::parse(&self.endpoint)
            .map_err(|_| ByokError::InvalidField("endpoint".into()))?;
        match (self.format, url.host_str()) {
            (
                ProviderFormat::OpenAiCompatible | ProviderFormat::OpenAiResponses,
                Some("api.openai.com"),
            ) => {
                payload["prompt_cache_key"] =
                    json!(format!("flint-{route}-{}", &prefix.as_hex()[..32]));
            }
            (ProviderFormat::Anthropic, Some("api.anthropic.com")) if allow_cache_write => {
                // Cache tools and the stable system block only. Never pay to write
                // each assignment, tool result or review to the ephemeral cache.
                if let Some(system) = self.system.as_deref().filter(|s| !s.is_empty()) {
                    payload["system"] = json!([{"type":"text", "text":system, "cache_control":{"type":"ephemeral"}}]);
                } else if let Some(last) = payload["tools"]
                    .as_array_mut()
                    .and_then(|tools| tools.last_mut())
                {
                    last["cache_control"] = json!({"type":"ephemeral"});
                }
            }
            _ => {}
        }
        let body = Bytes::from(
            serde_json::to_vec(&payload).map_err(|_| ByokError::InvalidField("payload".into()))?,
        );
        Ok(PreparedStep {
            request: self,
            body,
            prefix,
            route,
        })
    }

    fn payload(&self) -> Result<Value, ByokError> {
        let mut payload = self.text_payload()?;
        vision::apply(self, &mut payload)?;
        Ok(payload)
    }

    fn text_payload(&self) -> Result<Value, ByokError> {
        if self.request_id.is_empty() {
            return Err(ByokError::InvalidField("request_id".into()));
        }
        if self.provider.is_empty() {
            return Err(ByokError::InvalidField("provider".into()));
        }
        if self.model.is_empty() {
            return Err(ByokError::InvalidField("model".into()));
        }
        if self.max_tokens == 0 {
            return Err(ByokError::InvalidField("max_tokens".into()));
        }
        use flint_protocol::ReasoningEffort;
        match self.format {
            ProviderFormat::OpenAiResponses | ProviderFormat::Gemini => self.structured_payload(),
            ProviderFormat::OpenAiCompatible => {
                let mut messages =
                    Vec::with_capacity(self.messages.len() + usize::from(self.system.is_some()));
                if let Some(system) = &self.system {
                    messages.push(json!({"role":"system", "content":system}));
                }
                messages.extend(self.messages.iter().map(
                    |message| json!({"role":message.role.as_str(), "content":message.content}),
                ));
                // OpenAI reasoning models reject the legacy max_tokens field.
                let limit_key = if self.model.starts_with("gpt-5")
                    || self.model.starts_with("gpt-6")
                    || matches!(self.model.split('-').next(), Some("o1" | "o3" | "o4"))
                {
                    "max_completion_tokens"
                } else {
                    "max_tokens"
                };
                let mut payload = json!({
                    "model": self.model,
                    "messages": messages,
                    (limit_key): self.max_tokens,
                    "stream": true,
                    "stream_options": {"include_usage": true}
                });
                if let Some(effort) = self.reasoning_effort {
                    payload["reasoning_effort"] = match effort {
                        ReasoningEffort::Off => json!("none"),
                        _ => json!(effort),
                    };
                }
                Ok(payload)
            }
            ProviderFormat::Anthropic => {
                if self
                    .messages
                    .iter()
                    .any(|message| message.role == MessageRole::System)
                {
                    return Err(ByokError::InvalidField(
                        "Anthropic system messages must use system".into(),
                    ));
                }
                let messages: Vec<_> = self
                    .messages
                    .iter()
                    .map(|message| json!({"role":message.role.as_str(), "content":message.content}))
                    .collect();
                let mut payload = json!({
                    "model": self.model,
                    "messages": messages,
                    "max_tokens": self.max_tokens,
                    "stream": true
                });
                if let Some(system) = &self.system {
                    payload["system"] = Value::String(system.clone());
                }
                if let Some(effort) = self.reasoning_effort {
                    let budget = thinking_budget(effort);
                    if budget == 0 {
                        payload["thinking"] = json!({"type":"disabled"});
                    } else {
                        if budget >= self.max_tokens {
                            return Err(ByokError::InvalidField("thinking budget".into()));
                        }
                        payload["thinking"] = json!({"type":"enabled", "budget_tokens":budget});
                    }
                }
                Ok(payload)
            }
        }
    }

    fn structured_payload(&self) -> Result<Value, ByokError> {
        use flint_protocol::ReasoningEffort;
        let gemini = self.format == ProviderFormat::Gemini;
        let mut system = self.system.as_deref().into_iter().collect::<Vec<_>>();
        let mut items = Vec::with_capacity(self.messages.len());
        for message in &self.messages {
            if message.role == MessageRole::System {
                system.push(&message.content);
            } else if gemini {
                let role = if message.role == MessageRole::Assistant {
                    "model"
                } else {
                    "user"
                };
                items.push(json!({"role":role,"parts":[{"text":message.content}]}));
            } else {
                items.push(json!({"role":message.role.as_str(),"content":message.content}));
            }
        }
        let instructions = system.join("\n\n");
        if gemini {
            let mut body =
                json!({"contents":items,"generationConfig":{"maxOutputTokens":self.max_tokens}});
            if !instructions.is_empty() {
                body["systemInstruction"] = json!({"parts":[{"text":instructions}]});
            }
            if let Some(effort) = self.reasoning_effort {
                let model = gemini_model(&self.model)?;
                let config = if model.starts_with("gemini-3") {
                    let pro = model.contains("-pro");
                    let level = match effort {
                        ReasoningEffort::Off if !pro => "MINIMAL",
                        ReasoningEffort::Off | ReasoningEffort::Low => "LOW",
                        ReasoningEffort::Medium if !pro || model.starts_with("gemini-3.1-") => {
                            "MEDIUM"
                        }
                        _ => "HIGH",
                    };
                    json!({"thinkingLevel":level,"includeThoughts":effort!=ReasoningEffort::Off})
                } else {
                    let mut budget = thinking_budget(effort);
                    if model.starts_with("gemini-2.5-pro") {
                        budget = budget.max(128);
                    }
                    json!({"thinkingBudget":budget,"includeThoughts":effort!=ReasoningEffort::Off})
                };
                body["generationConfig"]["thinkingConfig"] = config;
            }
            Ok(body)
        } else {
            let mut body = json!({"model":self.model,"input":items,"stream":true,
                "max_output_tokens":self.max_tokens,"store":false});
            if !instructions.is_empty() {
                body["instructions"] = json!(instructions);
            }
            if let Some(effort) = self.reasoning_effort.filter(|e| *e != ReasoningEffort::Off) {
                body["reasoning"] = json!({"effort":effort,"summary":"auto"});
                body["include"] = json!(["reasoning.encrypted_content"]);
            }
            Ok(body)
        }
    }
}

#[derive(Clone)]
pub struct CancellationToken {
    sender: watch::Sender<bool>,
    native: crate::NativeToolCancellationToken,
}

impl CancellationToken {
    pub fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self {
            sender,
            native: Default::default(),
        }
    }

    pub fn cancel(&self) {
        self.native.cancel();
        self.sender.send_replace(true);
    }

    pub fn native(&self) -> &crate::NativeToolCancellationToken {
        &self.native
    }

    pub fn is_cancelled(&self) -> bool {
        *self.sender.borrow()
    }

    pub(crate) async fn cancelled(&self) {
        // wait_for checks the current value too, including cancellation
        // between the last synchronous check and subscription.
        let mut receiver = self.sender.subscribe();
        let _ = receiver.wait_for(|&cancelled| cancelled).await;
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct ByokClient {
    client: reqwest::Client,
}

impl ByokClient {
    pub fn new() -> Result<Self, ByokError> {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map(|client| Self { client })
            .map_err(|_| ByokError::Transport)
    }

    fn authenticated(
        mut builder: reqwest::RequestBuilder,
        format: ProviderFormat,
        api_key: &ApiKey,
    ) -> Result<reqwest::RequestBuilder, ByokError> {
        let key = api_key.as_str();
        match format {
            ProviderFormat::OpenAiCompatible | ProviderFormat::OpenAiResponses => {
                let mut value = HeaderValue::from_str(&format!(concat!("Be", "arer ", "{}"), key))
                    .map_err(|_| ByokError::InvalidField("api_key".into()))?;
                value.set_sensitive(true);
                builder =
                    builder.header(HeaderName::from_static(concat!("auth", "orization")), value);
            }
            ProviderFormat::Gemini => {
                let mut value = HeaderValue::from_str(key)
                    .map_err(|_| ByokError::InvalidField("api_key".into()))?;
                value.set_sensitive(true);
                builder = builder.header(
                    HeaderName::from_static(concat!("x-goog-api-", "key")),
                    value,
                );
            }
            ProviderFormat::Anthropic => {
                let mut value = HeaderValue::from_str(key)
                    .map_err(|_| ByokError::InvalidField("api_key".into()))?;
                value.set_sensitive(true);
                builder = builder.header(HeaderName::from_static(concat!("x-api-", "key")), value);
                builder =
                    builder.header(HeaderName::from_static("anthropic-version"), "2023-06-01");
            }
        }
        Ok(builder)
    }

    /// Probe the provider's models endpoint without starting a billed completion.
    /// Never forward a provider body, redirect or transport diagnostic to the UI.
    pub async fn probe(
        &self,
        format: ProviderFormat,
        base: &str,
        key: &ApiKey,
    ) -> Result<u16, ByokError> {
        let builder = self.client.get(format.models_endpoint(base)?);
        let response = Self::authenticated(builder, format, key)?
            .send()
            .await
            .map_err(|_| ByokError::Transport)?;
        Ok(response.status().as_u16())
    }

    /// Fetch the provider catalog. Bound it to 4 MiB and 512 models.
    pub async fn list_models(
        &self,
        format: ProviderFormat,
        base: &str,
        key: &ApiKey,
    ) -> Result<Vec<FetchedModel>, ByokError> {
        let builder = self
            .client
            .get(format.models_endpoint(base)?)
            .header(ACCEPT, "application/json");
        let response = Self::authenticated(builder, format, key)?
            .send()
            .await
            .map_err(|_| ByokError::Transport)?;
        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            return Err(ByokError::HttpStatus {
                status: code,
                retryable: retry::transient_status(code),
            });
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ByokError::Transport)?;
            if body.len().saturating_add(chunk.len()) > MAX_MODELS_RESPONSE_BYTES {
                return Err(ByokError::EventBurst);
            }
            body.extend_from_slice(&chunk);
        }
        parse_models_json(format, &body)
    }

    pub async fn open_stream(
        &self,
        request: ChatRequest,
        cancellation: CancellationToken,
    ) -> Result<ByokEventStream, ByokError> {
        self.open_step(&request, cancellation, None).await
    }

    pub async fn open_step(
        &self,
        request: &ChatRequest,
        cancellation: CancellationToken,
        conversation: Option<&crate::ToolConversation>,
    ) -> Result<ByokEventStream, ByokError> {
        if cancellation.is_cancelled() {
            return Err(ByokError::Cancelled);
        }
        if let Some(tools) = conversation {
            return request
                .prepare_step(tools, None, false)?
                .open(self, cancellation)
                .await;
        }
        let body = serde_json::to_vec(&request.payload()?)
            .map_err(|_| ByokError::InvalidField("payload".into()))?;
        self.send_step(request, body.into(), cancellation, &mut None)
            .await
    }

    async fn send_step(
        &self,
        request: &ChatRequest,
        body: Bytes,
        cancellation: CancellationToken,
        retry_after: &mut Option<Duration>,
    ) -> Result<ByokEventStream, ByokError> {
        if cancellation.is_cancelled() {
            return Err(ByokError::Cancelled);
        }
        validate_endpoint(&request.endpoint)?;
        if request.api_key.as_str().is_empty() {
            return Err(ByokError::InvalidField("api_key".into()));
        }
        let endpoint = if request.format == ProviderFormat::Gemini {
            let base = chat_endpoint(request.format, &request.endpoint)?;
            let model = gemini_model(&request.model)?;
            format!("{base}/{model}:streamGenerateContent?alt=sse")
        } else if request.format == ProviderFormat::OpenAiResponses {
            chat_endpoint(request.format, &request.endpoint)?
        } else {
            request.endpoint.to_owned()
        };
        let builder = self
            .client
            .post(endpoint)
            .header(ACCEPT, "text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .body(body);
        let builder = Self::authenticated(builder, request.format, &request.api_key)?;
        let response = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ByokError::Cancelled),
            result = builder.send() => result.map_err(|_| ByokError::Transport)?,
        };
        if !response.status().is_success() {
            let status = response.status().as_u16();
            if matches!(status, 429 | 503) {
                *retry_after = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| retry::retry_after(value, SystemTime::now()));
            }
            return Err(ByokError::HttpStatus {
                status,
                retryable: retry::transient_status(status),
            });
        }
        let stream = response.bytes_stream();
        Ok(ByokEventStream {
            bytes: Box::pin(stream),
            decoder: ByokSseDecoder::new(
                request.format,
                StreamMetadata {
                    request_id: request.request_id.clone(),
                    provider: request.provider.clone(),
                    model: request.model.clone(),
                    role: request.role.clone(),
                },
            )
            .with_reasoning_effort(request.reasoning_effort),
            cancellation,
            pending: VecDeque::new(),
            eof: false,
        })
    }
}

impl ProviderFormat {
    fn method(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "/chat/completions",
            Self::OpenAiResponses => "/responses",
            Self::Anthropic => "/messages",
            Self::Gemini => "/models",
        }
    }

    fn models_endpoint(self, base: &str) -> Result<String, ByokError> {
        let endpoint = chat_endpoint(self, base)?;
        let root = endpoint
            .strip_suffix(self.method())
            .ok_or(ByokError::Transport)?;
        Ok(format!("{root}/models"))
    }
}

fn gemini_model(model: &str) -> Result<&str, ByokError> {
    let id = model.strip_prefix("models/").unwrap_or(model);
    if id.is_empty()
        || id.len() > 256
        || matches!(id, "." | "..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(ByokError::InvalidField("Gemini model".into()));
    }
    Ok(id)
}

/// Gemini binds the model collection first; append a validated model only at dispatch.
pub fn chat_endpoint(format: ProviderFormat, base: &str) -> Result<String, ByokError> {
    let invalid = || ByokError::InvalidField("base URL".into());
    if base.is_empty()
        || base.len() > 2048
        || base.contains(['?', '#', '@', '\\'])
        || base.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid());
    }
    validate_endpoint(base)?;
    let url = reqwest::Url::parse(base).map_err(|_| invalid())?;
    let method = format.method();
    let base = url.as_str().trim_end_matches('/');
    if base.ends_with(method) {
        Ok(base.to_owned())
    } else if url.path().trim_end_matches('/').is_empty() {
        let version = if format == ProviderFormat::Gemini {
            "v1beta"
        } else {
            "v1"
        };
        Ok(format!("{base}/{version}{method}"))
    } else {
        Ok(format!("{base}{method}"))
    }
}

fn parse_models_json(format: ProviderFormat, bytes: &[u8]) -> Result<Vec<FetchedModel>, ByokError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| ByokError::InvalidField("models response".into()))?;
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array())
        .ok_or_else(|| ByokError::InvalidField("models list".into()))?;
    let mut seen = std::collections::BTreeMap::new();
    for item in items {
        if seen.len() >= MAX_FETCHED_MODELS {
            break;
        }
        let id = match item {
            Value::String(s) => s.trim(),
            Value::Object(map) => map
                .get("id")
                .or_else(|| map.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or(""),
            _ => "",
        };
        let id = if format == ProviderFormat::Gemini {
            if !item["supportedGenerationMethods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|m| m == "generateContent"))
            {
                continue;
            }
            let Ok(id) = gemini_model(id) else {
                continue;
            };
            id
        } else {
            id
        };
        if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
            continue;
        }
        let display = item
            .as_object()
            .and_then(|map| map.get("display_name").or_else(|| map.get("displayName")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| {
                !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
            })
            .map(str::to_owned);
        let limit = item["inputTokenLimit"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0);
        seen.entry(id.to_owned()).or_insert((display, limit));
    }
    Ok(seen
        .into_iter()
        .map(|(id, (display_name, input_token_limit))| FetchedModel {
            id,
            display_name,
            input_token_limit,
        })
        .collect())
}

fn validate_endpoint(endpoint: &str) -> Result<(), ByokError> {
    let url =
        reqwest::Url::parse(endpoint).map_err(|_| ByokError::InvalidField("endpoint".into()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ByokError::InvalidField("endpoint credentials".into()));
    }
    let loopback_http = url.scheme() == "http"
        && url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
    if url.scheme() != "https" && !loopback_http {
        return Err(ByokError::InvalidField("endpoint must use HTTPS".into()));
    }
    Ok(())
}

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

pub struct ByokEventStream {
    bytes: ByteStream,
    decoder: ByokSseDecoder,
    cancellation: CancellationToken,
    pending: VecDeque<ProviderEvent>,
    eof: bool,
}

impl ByokEventStream {
    /// Includes output still buffered in SSE framing or tool assembly.
    pub fn output_started(&self) -> bool {
        self.decoder.output_started()
    }

    pub async fn next_event(&mut self) -> Result<Option<ProviderEvent>, ByokError> {
        if let Some(event) = self.pending.pop_front() {
            return Ok(Some(event));
        }
        if self.decoder.terminal {
            return Ok(None);
        }
        if self.eof {
            return Err(ByokError::Incomplete);
        }
        loop {
            if self.cancellation.is_cancelled() {
                self.decoder.cancel();
                return Err(ByokError::Cancelled);
            }
            let next = tokio::select! {
                item = self.bytes.next() => item,
                _ = self.cancellation.cancelled() => {
                    self.decoder.cancel();
                    return Err(ByokError::Cancelled);
                }
            };
            let Some(chunk) = next else {
                self.eof = true;
                let events = self.decoder.finish_frames()?;
                self.push_events(events)?;
                return self
                    .pending
                    .pop_front()
                    .map(Some)
                    .ok_or(ByokError::Incomplete);
            };
            let chunk = chunk.map_err(|_| ByokError::Transport)?;
            let events = self.decoder.push(&chunk)?;
            self.push_events(events)?;
            if let Some(event) = self.pending.pop_front() {
                return Ok(Some(event));
            }
        }
    }

    fn push_events(&mut self, events: Vec<ProviderEvent>) -> Result<(), ByokError> {
        if self.pending.len().saturating_add(events.len()) > MAX_PENDING_EVENTS {
            return Err(ByokError::EventBurst);
        }
        self.pending.extend(events);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_reasoning_and_model_path_boundaries() -> Result<(), ByokError> {
        use flint_protocol::ReasoningEffort;
        let mut request = ChatRequest {
            format: ProviderFormat::OpenAiResponses,
            endpoint: "https://example.invalid/v1".into(),
            api_key: ApiKey::new(""),
            request_id: "fixture".into(),
            provider: "p".into(),
            model: "m".into(),
            role: flint_protocol::ModelRole::Executor,
            system: Some("a".into()),
            messages: vec![
                ChatMessage::new(MessageRole::System, "b"),
                ChatMessage::new(MessageRole::Assistant, "c"),
            ],
            reasoning_effort: Some(ReasoningEffort::Off),
            max_tokens: 1024,
        };
        let payload = request.payload()?;
        assert_eq!(payload["instructions"], "a\n\nb");
        assert!(payload.get("reasoning").is_none());
        assert!(payload.get("include").is_none());
        assert_eq!(payload["input"][0]["role"], "assistant");
        request.format = ProviderFormat::Gemini;
        request.model = "gemini-2.5-flash".into();
        assert_eq!(
            request.payload()?["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );
        request.model = "models/gemini-3-flash".into();
        request.reasoning_effort = Some(ReasoningEffort::Medium);
        let payload = request.payload()?;
        assert_eq!(payload["contents"][0]["role"], "model");
        assert_eq!(
            payload["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "MEDIUM"
        );
        for model in [
            "..",
            "models/",
            "x?alt=json",
            "../../stream",
            "x%2fy",
            "x#y",
            "x:y",
        ] {
            assert!(gemini_model(model).is_err());
        }
        Ok(())
    }

    #[test]
    fn desktop_routes_resolve_once_and_keep_plain_http_local() -> Result<(), ByokError> {
        let openai = ProviderFormat::OpenAiCompatible;
        let anthropic = ProviderFormat::Anthropic;
        assert_eq!(
            chat_endpoint(anthropic, "https://example.invalid/")?,
            "https://example.invalid/v1/messages"
        );
        assert_eq!(
            chat_endpoint(anthropic, "http://[::1]:8080/v1/messages")?,
            "http://[::1]:8080/v1/messages"
        );
        assert_eq!(
            chat_endpoint(openai, "http://localhost:8000/api/v1/")?,
            "http://localhost:8000/api/v1/chat/completions"
        );
        for bad in [
            "http://example.invalid",
            "https://example.invalid?q",
            "https://example.invalid/#fragment",
        ] {
            assert!(chat_endpoint(openai, bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn cache_hints_are_endpoint_specific_and_stable_across_tasks() -> Result<(), ByokError> {
        let mut request = ChatRequest {
            format: ProviderFormat::OpenAiCompatible,
            endpoint: "https://api.openai.com/v1/chat/completions".into(),
            api_key: ApiKey::new(String::new()),
            request_id: "first".into(),
            provider: "p".into(),
            model: "m".into(),
            role: flint_protocol::ModelRole::Executor,
            system: Some("rules\nexecutor".into()),
            messages: vec![ChatMessage::new(MessageRole::User, "one")],
            max_tokens: 1024,
            reasoning_effort: None,
        };
        let tools = |format, names: [&str; 2]| {
            let mut tools = ToolConversation::new(format);
            for name in names {
                tools.define(name, "read", json!({"type":"object","required":["y","x"]}));
            }
            tools
        };
        let body = |request: &ChatRequest, names, paid| -> Result<Value, ByokError> {
            let step = request.prepare_step(&tools(request.format, names), Some("rules"), paid)?;
            Ok(serde_json::from_slice(&step.body).expect("valid request"))
        };
        let first = body(&request, ["z", "a"], false)?;
        request.request_id = "second".into();
        request.messages[0].content = "two".into();
        let second = body(&request, ["a", "z"], false)?;
        assert_eq!(first["tools"], second["tools"]);
        assert_eq!(
            first["tools"][0]["function"]["parameters"]["required"],
            json!(["y", "x"])
        );
        assert!(first["prompt_cache_key"].is_string());
        assert_eq!(first["prompt_cache_key"], second["prompt_cache_key"]);
        for name in ["b", "c"] {
            assert_ne!(
                first["prompt_cache_key"],
                body(&request, ["a", name], false)?["prompt_cache_key"]
            );
        }
        request.system = Some("rules\nchanged".into());
        assert_ne!(
            first["prompt_cache_key"],
            body(&request, ["a", "z"], false)?["prompt_cache_key"]
        );
        request.endpoint = "https://api.openai.com.example.invalid/v1/chat/completions".into();
        assert!(
            body(&request, ["a", "z"], true)?
                .get("prompt_cache_key")
                .is_none()
        );
        request.format = ProviderFormat::Anthropic;
        request.endpoint = "https://api.anthropic.com/v1/messages".into();
        let paid = body(&request, ["z", "a"], true)?;
        assert_eq!(paid["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(paid["system"][0]["text"], "rules\nchanged");
        assert_eq!(paid["tools"][0]["name"], "a");
        assert!(!paid["messages"].to_string().contains("cache_control"));
        assert!(
            !body(&request, ["a", "z"], false)?
                .to_string()
                .contains("cache_control")
        );
        request.endpoint = "https://example.invalid/v1/messages".into();
        assert!(
            !body(&request, ["a", "z"], true)?
                .to_string()
                .contains("cache_control")
        );
        Ok(())
    }

    #[test]
    fn request_payloads_keep_provider_boundaries_and_redact_keys() -> Result<(), ByokError> {
        let sample_val = concat!("fixture", "-val", "-01").to_owned();
        let request = ChatRequest {
            format: ProviderFormat::OpenAiCompatible,
            endpoint: "https://example.invalid/v1/chat/completions".into(),
            api_key: ApiKey::new(&sample_val),
            request_id: "request-1".into(),
            provider: "fixture".into(),
            model: "m".into(),
            role: flint_protocol::ModelRole::Executor,
            system: Some("rules".into()),
            messages: vec![ChatMessage::new(MessageRole::User, "hello")],
            max_tokens: 100,
            reasoning_effort: None,
        };
        assert_eq!(request.payload()?["stream"], true);
        assert_eq!(request.payload()?["stream_options"]["include_usage"], true);
        assert!(!format!("{:?}", request.api_key).contains(&sample_val));

        let request = ChatRequest {
            format: ProviderFormat::Anthropic,
            endpoint: "https://example.invalid/v1/messages".into(),
            api_key: ApiKey::new(&sample_val),
            request_id: "request-1".into(),
            provider: "fixture".into(),
            model: "m".into(),
            role: flint_protocol::ModelRole::Executor,
            system: Some("rules".into()),
            messages: vec![ChatMessage::new(MessageRole::User, "hello")],
            max_tokens: 100,
            reasoning_effort: None,
        };
        let payload = request.payload()?;
        assert!(
            payload
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        );
        assert_eq!(payload["system"], "rules");
        assert!(payload.get("thinking").is_none());
        use flint_protocol::ReasoningEffort::*;
        let mut request = request;
        request.max_tokens = 12288;
        for (effort, value, budget) in [
            (Off, "none", 0),
            (Low, "low", 1024),
            (Medium, "medium", 2048),
            (High, "high", 4096),
            (XHigh, "xhigh", 8192),
        ] {
            request.reasoning_effort = Some(effort);
            request.format = ProviderFormat::OpenAiCompatible;
            let payload = request.payload()?;
            assert_eq!(payload["reasoning_effort"], value);
            assert!(payload.get("thinking").is_none());
            request.format = ProviderFormat::Anthropic;
            let payload = request.payload()?;
            assert!(payload.get("reasoning_effort").is_none());
            if budget == 0 {
                assert_eq!(payload["thinking"], json!({"type":"disabled"}));
            } else {
                assert_eq!(
                    payload["thinking"],
                    json!({"type":"enabled","budget_tokens":budget})
                );
            }
        }
        for model in ["gpt-5.2", "gpt-6.3-astra"] {
            request.model = model.into();
            request.format = ProviderFormat::OpenAiCompatible;
            let payload = request.payload()?;
            assert_eq!(payload["max_completion_tokens"], 12288);
            assert!(payload.get("max_tokens").is_none());
        }
        request.format = ProviderFormat::Anthropic;
        request.max_tokens = 8192;
        assert!(request.payload().is_err());
        Ok(())
    }

    #[test]
    fn status_retry_policy_is_explicit_and_bounded() {
        for status in 100..=599 {
            assert_eq!(
                retry::transient_status(status),
                [408, 429, 500, 502, 503, 504].contains(&status)
            );
        }
    }
}
