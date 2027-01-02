use flint_core::{
    ByokError, ByokSseDecoder, ProviderEvent, ProviderFormat, SseDecoder, SseError, SseFrame,
    StreamMetadata,
};
use flint_protocol::{Confidence, ModelRole};

#[path = "byok_sse/health.rs"]
mod health;

fn metadata() -> StreamMetadata {
    StreamMetadata {
        request_id: "req-1".into(),
        provider: "fixture".into(),
        model: "model-1".into(),
        role: ModelRole::Executor,
    }
}

#[test]
fn responses_accept_late_identifiers_but_reject_conflicting_fragments() -> Result<(), ByokError> {
    use serde_json::json;
    let decode = |id: &str, done: &str| {
        let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiResponses, metadata());
        let frames = [
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":null,"call_id":""}}),
            json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"item","delta":r#"{"path":"src/a"}"#}),
            json!({"type":"response.function_call_arguments.done","output_index":0,"arguments":r#"{ "path": "src/a" }"#}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","id":id,"status":null,"call_id":"call","name":"read_file","arguments":done}}),
            json!({"type":"response.completed","response":{"status":null}}),
        ];
        let stream: String = frames
            .iter()
            .map(|frame| format!("data: {frame}\n\n"))
            .collect();
        decoder.push(stream.as_bytes())
    };
    let args = r#"{ "path":"src/a" }"#;
    let events = decode("item", args)?;
    assert!(
        matches!(&events[..], [ProviderEvent::ToolRound(round), ProviderEvent::Finished { .. }] if round.calls[0].id == "call")
    );
    assert!(decode("different", args).is_err());
    assert!(decode("item", r#"{"path":"src/b"}"#).is_err());
    Ok(())
}

#[test]
fn sse_handles_arbitrary_byte_chunks_utf8_and_crlf() -> Result<(), Box<dyn std::error::Error>> {
    let input = b": keep alive\r\nevent: message\r\nid: 7\r\nretry: 2500\r\ndata: first\r\ndata: \xe4\xb8\xad\xf0\x9f\xaa\xa8\r\n\r\n";
    let mut parser = SseDecoder::new(4096);
    let mut frames = Vec::new();
    for chunk in input.chunks(1) {
        frames.extend(parser.push(chunk)?);
    }
    frames.extend(parser.finish()?);
    assert_eq!(
        frames,
        vec![SseFrame {
            event: Some("message".into()),
            data: "first\n中🪨".into(),
            id: Some("7".into()),
            retry: Some(2500),
        }]
    );
    Ok(())
}

#[test]
fn sse_rejects_invalid_utf8_and_unbounded_lines() {
    let mut parser = SseDecoder::new(8);
    assert!(matches!(
        parser.push(b"data: 123456789"),
        Err(SseError::FrameTooLarge { .. })
    ));

    let mut parser = SseDecoder::new(128);
    assert!(matches!(
        parser.push(b"data: \xff\n\n"),
        Err(SseError::InvalidUtf8)
    ));
}

#[test]
fn sse_handles_split_cr_empty_chunks_and_fast_path_coalesced_frames()
-> Result<(), Box<dyn std::error::Error>> {
    let mut parser = SseDecoder::new(64);
    assert!(parser.push(b"data: alpha\r")?.is_empty());
    assert!(parser.push(b"")?.is_empty());
    let frames = parser.push(b"\n\rdata: beta\r\r\ndata: gamma\n\n")?;
    assert_eq!(
        frames,
        vec![
            SseFrame {
                event: None,
                data: "alpha".into(),
                id: None,
                retry: None,
            },
            SseFrame {
                event: None,
                data: "beta".into(),
                id: None,
                retry: None,
            },
            SseFrame {
                event: None,
                data: "gamma".into(),
                id: None,
                retry: None,
            },
        ]
    );
    assert!(parser.finish()?.is_empty());

    // Split line across chunks that crosses the residual frame budget must fail before copying.
    let mut bounded = SseDecoder::new(8);
    assert!(bounded.push(b"data")?.is_empty());
    assert!(matches!(
        bounded.push(b": 123456\n"),
        Err(SseError::FrameTooLarge { limit: 8 })
    ));
    Ok(())
}

#[test]
fn openai_compatible_stream_emits_text_usage_and_done() -> Result<(), ByokError> {
    let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
    let input = r#"data: {"choices":[{"delta":{"content":"中"}}]}

data: {"choices":[{"delta":{"reasoning_content":"think"}}]}

data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":3},"completion_tokens_details":{"reasoning_tokens":1}}}

data: [DONE]

"#
    .as_bytes();
    let mut events = Vec::new();
    for chunk in input.chunks(3) {
        events.extend(decoder.push(chunk)?);
    }
    events.extend(decoder.finish()?);
    assert!(matches!(events[0], ProviderEvent::TextDelta(ref text) if text == "中"));
    assert!(matches!(events[1], ProviderEvent::ThinkingDelta(ref text) if text == "think"));
    let ProviderEvent::Usage(usage) = &events[2] else {
        panic!("expected usage")
    };
    assert_eq!(usage.input_tokens, Some(12));
    assert_eq!(usage.output_tokens, Some(4));
    assert_eq!(usage.reasoning_tokens, Some(1));
    assert_eq!(usage.cache_read_tokens, Some(3));
    assert_eq!(usage.uncached_tokens, Some(9));
    assert!(matches!(
        events[3],
        ProviderEvent::Finished { reason: None }
    ));
    assert_eq!(usage.confidence, Confidence::Reported);
    Ok(())
}

#[test]
fn openai_partial_usage_snapshots_preserve_known_categories() -> Result<(), ByokError> {
    let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
    let first = decoder.push(
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\n",
    )?;
    assert!(
        matches!(first[0], ProviderEvent::Usage(ref usage) if usage.uncached_tokens == Some(9))
    );

    let second = decoder.push(b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":4}}\n\n")?;
    let ProviderEvent::Usage(usage) = &second[0] else {
        panic!("expected updated usage snapshot")
    };
    assert_eq!(usage.input_tokens, Some(12));
    assert_eq!(usage.output_tokens, Some(4));
    assert_eq!(usage.cache_read_tokens, Some(3));
    assert_eq!(usage.uncached_tokens, Some(9));
    Ok(())
}

#[test]
fn anthropic_stream_accumulates_usage_and_text_deltas() -> Result<(), ByokError> {
    let mut decoder = ByokSseDecoder::new(ProviderFormat::Anthropic, metadata());
    let input = r#"event: message_start
data: {"type":"message_start","message":{"usage":{"input_tokens":20}}}

event: content_block_delta
data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"你"}}

event: content_block_delta
data: {"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"分析"}}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}

event: message_stop
data: {"type":"message_stop"}

"#
    .as_bytes();
    let events = decoder
        .push(input)?
        .into_iter()
        .chain(decoder.finish()?)
        .collect::<Vec<_>>();
    assert!(
        matches!(events[0], ProviderEvent::Usage(ref usage) if usage.input_tokens.is_none() && usage.uncached_tokens == Some(20))
    );
    assert!(matches!(events[1], ProviderEvent::TextDelta(ref text) if text == "你"));
    assert!(matches!(events[2], ProviderEvent::ThinkingDelta(ref text) if text == "分析"));
    let ProviderEvent::Usage(usage) = &events[3] else {
        panic!("expected cumulative usage")
    };
    assert_eq!(usage.input_tokens, Some(26));
    assert_eq!(usage.output_tokens, Some(5));
    assert_eq!(usage.cache_read_tokens, Some(4));
    assert_eq!(usage.cache_write_tokens, Some(2));
    assert_eq!(usage.uncached_tokens, Some(20));
    assert_eq!(usage.context_used, Some(26));
    assert!(
        matches!(events[4], ProviderEvent::Finished { reason: Some(ref reason) } if reason == "end_turn")
    );
    Ok(())
}

#[test]
fn provider_error_and_cancellation_are_explicit() -> Result<(), ByokError> {
    let mut decoder = ByokSseDecoder::new(ProviderFormat::Anthropic, metadata());
    let events = decoder.push(
        b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
    )?;
    assert!(
        matches!(events[0], ProviderEvent::Error { ref code, ref message, retryable: false } if code == "overloaded_error" && message.contains("过载"))
    );

    let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
    decoder.cancel();
    assert!(matches!(
        decoder.push(b"data: [DONE]\n\n"),
        Err(ByokError::Cancelled)
    ));
    Ok(())
}

#[test]
fn responses_redact_error_details_and_keep_permanent_causes() -> Result<(), ByokError> {
    for (kind, cause, retry, hint) in [
        ("bad_gateway", "server_error", true, "网关"),
        ("overloaded_error", "server_error", true, "过载"),
        ("rate_limit_error", "rate_limit_exceeded", true, "速率限制"),
        ("permission_error", "response.error", false, "权限"),
    ] {
        let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiResponses, metadata());
        let frame = serde_json::json!({
            "type":"error", "error":{"code":kind,"message":"private","retryable":true}
        });
        let events = decoder.push(format!("data: {frame}\n\n").as_bytes())?;
        assert!(
            matches!(events.as_slice(), [ProviderEvent::Error {code, message, retryable}]
            if code == cause && *retryable == retry && message.contains(hint) && !message.contains("private"))
        );
    }
    Ok(())
}

#[test]
fn residual_line_cannot_exceed_the_remaining_frame_budget() -> Result<(), SseError> {
    let mut parser = SseDecoder::new(12);
    assert!(parser.push(b"data:a\n:comment")?.is_empty());
    assert!(parser.push(b"\ndata:b")?.is_empty());
    assert_eq!(
        parser.push(b"c"),
        Err(SseError::FrameTooLarge { limit: 12 })
    );
    Ok(())
}

#[test]
fn openai_choice_end_is_not_the_transport_end() -> Result<(), ByokError> {
    let choice =
        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\n";
    let usage =
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":21,\"completion_tokens\":8}}\n\n";
    let done = b"data: [DONE]\n\n";
    for size in [1, 7, choice.len(), 4096] {
        let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
        let body = [choice.as_slice(), usage, done].concat();
        let mut events = Vec::new();
        for packet in body.chunks(size) {
            events.extend(decoder.push(packet)?);
        }
        events.extend(decoder.finish()?);
        assert!(
            matches!(events.as_slice(), [ProviderEvent::Usage(u), ProviderEvent::Finished { reason: Some(reason) }]
            if u.input_tokens == Some(21) && u.output_tokens == Some(8) && reason == "stop"),
            "expected final billing before a single end event, got {events:?}"
        );
    }
    Ok(())
}

#[test]
fn stream_eof_before_explicit_end_is_not_success() -> Result<(), ByokError> {
    for (format, part) in [
        (
            ProviderFormat::OpenAiCompatible,
            "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n",
        ),
        (
            ProviderFormat::Anthropic,
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        ),
    ] {
        let mut decoder = ByokSseDecoder::new(format, metadata());
        assert!(decoder.push(part.as_bytes())?.is_empty());
        assert!(
            decoder.finish().is_err(),
            "an incomplete response must not look successful"
        );
    }
    Ok(())
}

#[test]
fn terminal_events_are_final_even_in_a_coalesced_packet() -> Result<(), ByokError> {
    for (format, terminal) in [
        (ProviderFormat::OpenAiCompatible, "data: [DONE]\n\n"),
        (
            ProviderFormat::Anthropic,
            "data: {\"type\":\"message_stop\"}\n\n",
        ),
        (ProviderFormat::OpenAiCompatible, "data: {\"error\":{}}\n\n"),
    ] {
        let mut decoder = ByokSseDecoder::new(format, metadata());
        assert_eq!(decoder.push(terminal.repeat(2).as_bytes())?.len(), 1);
        assert!(decoder.push(terminal.as_bytes())?.is_empty());
        assert!(decoder.finish()?.is_empty());
    }
    Ok(())
}

#[test]
fn openai_tool_calls_accept_stop_reason_and_null_type_but_reject_length_truncation()
-> Result<(), ByokError> {
    let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
    let valid = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"type\":null,\"function\":{\"arguments\":\"\\\"a.txt\\\"}\"}}]},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let events = decoder.push(valid.as_bytes())?;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ProviderEvent::ToolRound(round) if round.calls.len() == 1 && round.calls[0].name == "read_file"))
    );

    let mut truncated = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
    let bad = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    assert_eq!(truncated.push(bad.as_bytes()), Err(ByokError::Incomplete));
    Ok(())
}
