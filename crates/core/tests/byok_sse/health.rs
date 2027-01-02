use super::*;
use flint_protocol::ReasoningEffort::{self, High, Low, Medium, Off, XHigh};
use serde_json::{Value, json};
use std::sync::Mutex;
use tokio::sync::broadcast::error::TryRecvError;

// These tests share the same process-wide diagnostic subscription.
static STREAM: Mutex<()> = Mutex::new(());

fn fixture(
    format: ProviderFormat,
    model: Value,
    top_p: Value,
    output: u32,
    reasoning: Value,
) -> String {
    let frames = match format {
        ProviderFormat::OpenAiCompatible => vec![
            json!({"model":model,"top_p":top_p,"choices":[{"delta":{"content":"好"}}]}),
            json!({"model":model,"top_p":top_p,"choices":[{"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"completion_tokens":output,
                "completion_tokens_details":{"reasoning_tokens":reasoning}}}),
        ],
        ProviderFormat::OpenAiResponses => vec![
            json!({"type":"response.created","response":{"model":model,"top_p":top_p}}),
            json!({"type":"response.output_text.delta","delta":"好"}),
            json!({"type":"response.completed","response":{"model":model,"top_p":top_p,
                "usage":{"output_tokens":output,"output_tokens_details":{"reasoning_tokens":reasoning}}}}),
        ],
        ProviderFormat::Anthropic => vec![
            json!({"type":"message_start","message":{"model":model,"top_p":top_p}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"好"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"stop"},
                "usage":{"output_tokens":output,"reasoning_tokens":reasoning}}),
            json!({"type":"message_stop"}),
        ],
        ProviderFormat::Gemini => vec![
            json!({"modelVersion":model,"topP":top_p,
                "candidates":[{"content":{"parts":[{"text":"好"}]}}]}),
            json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{
                "candidatesTokenCount":output,"thoughtsTokenCount":reasoning}}),
        ],
    };
    let mut body: String = frames.iter().map(|v| format!("data: {v}\n\n")).collect();
    if format == ProviderFormat::OpenAiCompatible {
        body.push_str("data: [DONE]\n\n");
    }
    body
}

fn decode(
    format: ProviderFormat,
    requested: &str,
    effort: Option<ReasoningEffort>,
    body: &str,
) -> Result<(Vec<ProviderEvent>, Vec<Value>), ByokError> {
    let _guard = STREAM.lock().expect("fixture lock");
    let mut signals = ByokSseDecoder::subscribe_health();
    let mut decoder = ByokSseDecoder::new(
        format,
        StreamMetadata {
            model: requested.into(),
            ..metadata()
        },
    )
    .with_reasoning_effort(effort);
    let mut events = Vec::new();
    for byte in body.as_bytes().chunks(1) {
        events.extend(decoder.push(byte)?);
    }
    events.extend(decoder.finish()?);
    assert!(decoder.finish()?.is_empty());
    let mut observed = Vec::new();
    while !signals.is_empty() {
        let (source, value) = signals.try_recv().expect("diagnostic");
        assert_eq!(source, format);
        observed.push(value);
    }
    Ok((events, observed))
}

#[test]
fn four_dialects_preserve_events_and_emit_each_anomaly_once() -> Result<(), ByokError> {
    for (format, requested, snapshot, swap, from, to) in [
        (
            ProviderFormat::OpenAiCompatible,
            "gpt-4o",
            "gpt-4o-2024-08-06",
            "gpt-4o-mini-2024-07-18",
            "gpt-4o",
            "gpt-4o-mini",
        ),
        (
            ProviderFormat::OpenAiResponses,
            "openai/gpt-5",
            "gpt-5-2025-08-07",
            "gpt-5-nano",
            "gpt-5",
            "gpt-5-nano",
        ),
        (
            ProviderFormat::Anthropic,
            "claude-opus-4-5",
            "claude-opus-4-5-20251101",
            "claude-haiku-4-5-20251001",
            "claude-opus",
            "claude-haiku",
        ),
        (
            ProviderFormat::Gemini,
            "models/gemini-2.5-pro",
            "gemini-2.5-pro-001",
            "gemini-2.5-flash",
            "gemini-pro",
            "gemini-flash",
        ),
    ] {
        let run = |effort, model, p, output, reasoning| {
            decode(
                format,
                requested,
                effort,
                &fixture(format, model, p, output, reasoning),
            )
        };
        let (normal, healthy) = run(Some(High), json!(snapshot), json!(1), 500, json!(3))?;
        assert!(healthy.is_empty());
        assert!(matches!(normal.as_slice(), [
            ProviderEvent::TextDelta(text), ProviderEvent::Usage(_), ProviderEvent::Finished { .. }
        ] if text == "好"));
        let (baseline, silent) = run(None, json!(snapshot), json!(1), 500, json!(0))?;
        assert!(silent.is_empty());
        let (events, observed) = run(Some(High), json!(swap), json!(0.8), 500, json!(0))?;
        assert_eq!(events, baseline);
        assert_eq!(
            observed,
            [
                json!({"signal":"TopPMismatch","observed":0.8}),
                json!({"signal":"ModelSubstituted","requested":from,"returned":to}),
                json!({"signal":"ReasoningCollapsed"}),
            ],
            "{format:?}"
        );
        let (_, collapsed) = run(Some(XHigh), json!(snapshot), json!(0.999999), 501, json!(0))?;
        assert_eq!(collapsed, [json!({"signal":"ReasoningCollapsed"})]);
        for effort in [None, Some(Off), Some(Low), Some(Medium)] {
            let (_, signals) = run(effort, json!(snapshot), json!(1.000001), 900, json!(0))?;
            assert!(signals.is_empty());
        }
        for (model, p, output, reasoning) in [
            (json!(null), json!(null), 800, json!(null)),
            (json!({"id":swap}), json!("0.4"), 600, json!(null)),
            (json!(""), json!([0.8]), 499, json!(0)),
            (json!("alias"), json!(false), 500, json!(1)),
            (json!(snapshot), json!(-0.1), 500, json!(1)),
            (json!(snapshot), json!(1.000002), 500, json!(1)),
            (json!(snapshot), json!({"value":0.2}), 500, json!(1)),
        ] {
            let (_, signals) = run(Some(High), model, p, output, reasoning)?;
            assert!(signals.is_empty(), "{format:?} {signals:?}");
        }
    }
    Ok(())
}

#[test]
fn only_final_usage_and_the_requested_effort_count() -> Result<(), ByokError> {
    let format = ProviderFormat::OpenAiCompatible;
    let first = r#"data: {"choices":[],"usage":{"completion_tokens":500,"completion_tokens_details":{"reasoning_tokens":0}}}"#;
    let last = r#"data: {"choices":[],"usage":{"completion_tokens":502,"completion_tokens_details":{"reasoning_tokens":2}}}"#;
    let body = format!("{first}\n\n{last}\n\ndata: [DONE]");
    let (events, signals) = decode(format, "o3", Some(XHigh), &body)?;
    assert!(signals.is_empty());
    assert!(matches!(events.as_slice(), [
        ProviderEvent::Usage(early), ProviderEvent::Usage(final_usage), ProviderEvent::Finished { .. }
    ] if early.reasoning_tokens == Some(0) && final_usage.reasoning_tokens == Some(2)));

    let claimed = r#"data: {"type":"response.completed","response":{"reasoning":{"effort":"high"},"usage":{"output_tokens":500,"output_tokens_details":{"reasoning_tokens":0}}}}"#;
    let (_, signals) = decode(ProviderFormat::OpenAiResponses, "o3", None, claimed)?;
    assert!(signals.is_empty());
    Ok(())
}

#[test]
fn an_initial_zero_is_not_evidence_for_a_later_output_total() -> Result<(), ByokError> {
    for (format, body) in [
        (
            ProviderFormat::OpenAiCompatible,
            concat!(
                "data: {\"choices\":[],\"usage\":{\"completion_tokens\":1,\"completion_tokens_details\":{\"reasoning_tokens\":0}}}\n\n",
                "data: {\"choices\":[],\"usage\":{\"completion_tokens\":500}}\n\n",
                "data: [DONE]\n\n",
            ),
        ),
        (
            ProviderFormat::Anthropic,
            concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"output_tokens\":1,\"reasoning_tokens\":0}}}\n\n",
                "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":500}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            ),
        ),
        (
            ProviderFormat::Gemini,
            concat!(
                "data: {\"usageMetadata\":{\"candidatesTokenCount\":1,\"thoughtsTokenCount\":0}}\n\n",
                "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"candidatesTokenCount\":500}}\n\n",
            ),
        ),
    ] {
        let (baseline, _) = decode(format, "model", None, body)?;
        let (events, signals) = decode(format, "model", Some(High), body)?;
        assert_eq!(events, baseline);
        assert!(signals.is_empty(), "{format:?} {signals:?}");
    }
    Ok(())
}

#[test]
fn response_metadata_is_bounded_and_never_scans_output() -> Result<(), ByokError> {
    let format = ProviderFormat::OpenAiCompatible;
    for model in ["unknown-route", "gpt-5\nprivate", &"gpt-5-mini".repeat(30)] {
        let frame = json!({"model":model,"choices":[{"delta":{
            "content":"private", "top_p":0.2, "model":"gpt-5-mini",
            "usage":{"reasoning_tokens":0}
        }}],"usage":{"completion_tokens":505}});
        let body = format!("data: {frame}\n\ndata: [DONE]\n\n");
        let (_, signals) = decode(format, "gpt-5", Some(High), &body)?;
        assert!(signals.is_empty());
    }
    let response = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"model\":\"claude-haiku-4-5\",\"top_p\":0.999998}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
    );
    let (_, signals) = decode(ProviderFormat::OpenAiResponses, "gpt-5", None, response)?;
    assert_eq!(
        signals,
        [
            json!({"signal":"TopPMismatch","observed":0.999998}),
            json!({"signal":"ModelSubstituted","requested":"gpt-5","returned":"claude-haiku"}),
        ]
    );
    Ok(())
}

#[test]
fn cancelled_failed_and_incomplete_streams_stay_silent() -> Result<(), ByokError> {
    let _guard = STREAM.lock().expect("fixture lock");
    let mut receiver = ByokSseDecoder::subscribe_health();
    let start = || {
        let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata())
            .with_reasoning_effort(Some(High));
        decoder.push(b"data: {\"choices\":[],\"top_p\":0,\"usage\":{\"completion_tokens\":600,\"reasoning_tokens\":0}}\n\n")?;
        Ok::<_, ByokError>(decoder)
    };
    let mut cancelled = start()?;
    cancelled.cancel();
    assert_eq!(cancelled.finish(), Err(ByokError::Cancelled));
    assert_eq!(start()?.finish(), Err(ByokError::Incomplete));
    assert!(matches!(
        start()?.push(b"data: {\"error\":{}}\n\n")?.as_slice(),
        [ProviderEvent::Error { .. }]
    ));
    assert!(matches!(
        start()?.push(b"data: {\n\n"),
        Err(ByokError::Json(_))
    ));
    assert!(matches!(
        start()?.push(b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":false}}\n\n"),
        Err(ByokError::InvalidField(_))
    ));
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    Ok(())
}

#[test]
fn a_stalled_diagnostic_reader_cannot_backpressure_the_stream() -> Result<(), ByokError> {
    let _guard = STREAM.lock().expect("fixture lock");
    let mut reader = ByokSseDecoder::subscribe_health();
    for _ in 0..100 {
        let mut decoder = ByokSseDecoder::new(ProviderFormat::OpenAiCompatible, metadata());
        let events = decoder.push(b"data: {\"choices\":[],\"top_p\":0.5}\n\ndata: [DONE]\n\n")?;
        assert!(matches!(
            events.as_slice(),
            [ProviderEvent::Finished { .. }]
        ));
    }
    assert!(matches!(reader.try_recv(), Err(TryRecvError::Lagged(_))));
    Ok(())
}
