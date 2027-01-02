use super::{ByokError, ByokSseDecoder, ProviderEvent, optional_u32};
use serde_json::Value;

fn classify_error(error: &Value, fallback: &'static str) -> ProviderEvent {
    let raw = super::error_code(error).unwrap_or(fallback);
    let (code, retryable) = match raw {
        "rate_limit_exceeded" | "rate_limit_error" | "too_many_requests" => {
            ("rate_limit_exceeded", true)
        }
        "server_error"
        | "upstream_error"
        | "overloaded_error"
        | "service_unavailable"
        | "internal_error"
        | "bad_gateway" => ("server_error", true),
        "context_length_exceeded" => ("context_length_exceeded", false),
        "insufficient_quota" => ("insufficient_quota", false),
        "response.incomplete" | "gemini.incomplete" => (raw, false),
        _ => (fallback, false),
    };
    // Error bodies can echo request headers and prompt text.
    ProviderEvent::Error {
        code: code.into(),
        message: "provider did not complete the response".into(),
        retryable,
    }
}

fn failure(code: &'static str) -> ProviderEvent {
    classify_error(&Value::Null, code)
}

fn invalid() -> ByokError {
    ByokError::InvalidField("stream event".into())
}

impl ByokSseDecoder {
    pub(super) fn decode_responses(
        &mut self,
        event: Option<&str>,
        value: &Value,
    ) -> Result<Vec<ProviderEvent>, ByokError> {
        let kind = value["type"].as_str().or(event).ok_or_else(invalid)?;
        let mut events = Vec::new();
        if !value["error"].is_null() {
            return Ok(vec![classify_error(&value["error"], "response.error")]);
        }
        match kind {
            "response.output_text.delta"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_text.delta"
            | "response.refusal.delta" => {
                let text = value["delta"].as_str().ok_or_else(invalid)?;
                if !text.is_empty() {
                    events.push(if kind.starts_with("response.reasoning") {
                        ProviderEvent::ThinkingDelta(text.to_owned())
                    } else {
                        ProviderEvent::TextDelta(text.to_owned())
                    });
                }
            }
            "response.output_item.added"
            | "response.output_item.done"
            | "response.function_call_arguments.delta"
            | "response.function_call_arguments.done" => {
                self.calls.response_item(kind, value)?;
            }
            "response.completed"
            | "response.incomplete"
            | "response.failed"
            | "response.cancelled" => {
                let response = &value["response"];
                if let Some(usage) = response.get("usage").filter(|u| !u.is_null()) {
                    if !usage.is_object() {
                        return Err(invalid());
                    }
                    self.health.observe_usage(self.format, usage);
                    self.usage.input_tokens = optional_u32(usage, "input_tokens")?;
                    self.usage.output_tokens = optional_u32(usage, "output_tokens")?;
                    self.usage.cache_read_tokens =
                        optional_u32(&usage["input_tokens_details"], "cached_tokens")?;
                    self.usage.reasoning_tokens =
                        optional_u32(&usage["output_tokens_details"], "reasoning_tokens")?;
                    self.usage.cache_write_tokens = Some(0);
                    self.usage.recompute_uncached()?;
                    events.push(ProviderEvent::Usage(Box::new(
                        self.usage.snapshot(&self.metadata),
                    )));
                }
                if kind == "response.incomplete"
                    && response.is_object()
                    && response["error"].is_null()
                    && response["incomplete_details"]["reason"] == "max_output_tokens"
                    && !self.calls.has_tool_calls()
                {
                    self.finish_reason = Some("length".into());
                    events.extend(self.terminal_events()?);
                } else if kind != "response.completed"
                    || !response.is_object()
                    || (!response["status"].is_null() && response["status"] != "completed")
                    || !response["error"].is_null()
                {
                    let fallback = if kind == "response.incomplete" {
                        "response.incomplete"
                    } else {
                        "response.failed"
                    };
                    events.push(classify_error(&response["error"], fallback));
                } else {
                    self.finish_reason = Some("stop".into());
                    events.extend(self.terminal_events()?);
                }
            }
            "error" => events.push(classify_error(value, "response.error")),
            _ => {}
        }
        Ok(events)
    }

    pub(super) fn decode_gemini(&mut self, value: &Value) -> Result<Vec<ProviderEvent>, ByokError> {
        let mut events = Vec::new();
        if let Some(usage) = value.get("usageMetadata") {
            if !usage.is_object() {
                return Err(invalid());
            }
            self.health.observe_usage(self.format, usage);
            let u = &mut self.usage;
            u.input_tokens = optional_u32(usage, "promptTokenCount")?.or(u.input_tokens);
            u.cache_read_tokens =
                optional_u32(usage, "cachedContentTokenCount")?.or(u.cache_read_tokens);
            u.cache_write_tokens = Some(0);
            u.reasoning_tokens = optional_u32(usage, "thoughtsTokenCount")?.or(u.reasoning_tokens);
            self.gemini_candidates =
                optional_u32(usage, "candidatesTokenCount")?.or(self.gemini_candidates);
            // Gemini reports visible candidates and thoughts separately. Flint
            // charges total output once, with reasoning as a subset.
            u.output_tokens = self
                .gemini_candidates
                .map(|n| {
                    n.checked_add(u.reasoning_tokens.unwrap_or(0))
                        .ok_or_else(invalid)
                })
                .transpose()?;
            u.recompute_uncached()?;
            events.push(ProviderEvent::Usage(Box::new(u.snapshot(&self.metadata))));
        }
        if !value["error"].is_null() || !value["promptFeedback"]["blockReason"].is_null() {
            events.push(failure("gemini.error"));
            return Ok(events);
        }
        let Some(candidate) = value["candidates"].as_array().and_then(|v| v.first()) else {
            return Ok(events);
        };
        if let Some(parts) = candidate["content"].get("parts") {
            for part in parts.as_array().ok_or_else(invalid)? {
                self.calls.gemini_part(part)?;
                if let Some(text) = part["text"].as_str().filter(|s| !s.is_empty()) {
                    events.push(if part["thought"] == true {
                        ProviderEvent::ThinkingDelta(text.into())
                    } else {
                        ProviderEvent::TextDelta(text.into())
                    });
                }
            }
        }
        if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
            if reason == "STOP" {
                self.finish_reason = Some("stop".into());
                events.extend(self.terminal_events()?);
            } else if reason == "MAX_TOKENS" && !self.calls.has_tool_calls() {
                self.finish_reason = Some("length".into());
                events.extend(self.terminal_events()?);
            } else if reason != "FINISH_REASON_UNSPECIFIED" {
                events.push(failure("gemini.incomplete"));
            }
        }
        Ok(events)
    }
}
