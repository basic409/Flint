use super::*;
use flint_core::{ByokSseDecoder, StreamMetadata, ToolConversation, chat_endpoint};
use flint_protocol::ReasoningEffort;
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};

type Test = Result<(), Box<dyn std::error::Error>>;
const FORMATS: [ProviderFormat; 4] = [
    ProviderFormat::OpenAiCompatible,
    ProviderFormat::Anthropic,
    ProviderFormat::OpenAiResponses,
    ProviderFormat::Gemini,
];

fn check_auth(wire: &str, format: ProviderFormat) {
    let headers = wire
        .split_once("\r\n\r\n")
        .expect("boundary")
        .0
        .to_ascii_lowercase();
    let key = test_credential();
    assert_eq!(headers.matches(&key).count(), 1);
    assert!(!headers.lines().next().expect("request").contains(&key));
    assert!(headers.contains(expected_header(format)));
}

#[tokio::test]
async fn four_catalogs_probe_and_filter_models_without_billed_requests() -> Test {
    let client = ByokClient::new()?;
    for format in FORMATS {
        let gemini = format == ProviderFormat::Gemini;
        let version = if gemini { "v1beta" } else { "v1" };
        let suffix = match format {
            ProviderFormat::Gemini => "models",
            ProviderFormat::OpenAiResponses => "responses",
            ProviderFormat::OpenAiCompatible => "chat/completions",
            ProviderFormat::Anthropic => "messages",
        };
        let expected = format!("https://example.invalid/{version}/{suffix}");
        assert_eq!(chat_endpoint(format, "https://example.invalid")?, expected);
        assert_eq!(chat_endpoint(format, &expected)?, expected);
        assert!(chat_endpoint(format, "https://example.invalid/?key=invalid").is_err());
        assert!(chat_endpoint(format, "http://example.invalid").is_err());
        for probe in [false, true] {
            let data = if gemini {
                json!({"models":[
                    {"name":"models/embedding","supportedGenerationMethods":["embedContent"]},
                    {"name":"models/model-1","supportedGenerationMethods":["generateContent"],"displayName":"模型","inputTokenLimit":12000}
                ]})
            } else {
                json!({"data":[{"id":"model-1","display_name":"模型"}]})
            };
            let (url, wire, server) = start_server(
                if probe { 401 } else { 200 },
                vec![serde_json::to_vec(&data)?],
                false,
            );
            let base = format!("{url}/{version}/{suffix}");
            let key = ApiKey::new(test_credential());
            if probe {
                assert_eq!(client.probe(format, &base, &key).await?, 401);
            } else {
                let models = client.list_models(format, &base, &key).await?;
                assert_eq!(models.len(), 1);
                assert_eq!(models[0].id, "model-1");
                assert_eq!(models[0].display_name.as_deref(), Some("模型"));
                assert_eq!(models[0].input_token_limit, gemini.then_some(12000));
            }
            let captured = wire.recv_timeout(Duration::from_secs(2))?;
            assert!(captured.starts_with(&format!("GET /stream/{version}/models ")));
            check_auth(&captured, format);
            server.join().expect("models server");
        }
    }
    Ok(())
}

fn response_events() -> Vec<Value> {
    let reasoning =
        json!({"type":"reasoning","id":"rs","summary":[],"encrypted_content":"opaque-fixture"});
    let item =
        json!({"type":"function_call","id":"fc","call_id":"call","name":"read","arguments":""});
    let mut done = item.clone();
    done["arguments"] = json!(r#"{"file":"文"}"#);
    vec![
        json!({"type":"response.output_item.added","output_index":0,"item":reasoning}),
        json!({"type":"response.reasoning_summary_text.delta","delta":"思"}),
        json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
        json!({"type":"response.output_text.delta","delta":"好"}),
        json!({"type":"response.output_item.added","output_index":1,"item":item}),
        json!({"type":"response.function_call_arguments.delta","item_id":"fc","output_index":1,"delta":"{\"file\":"}),
        json!({"type":"response.function_call_arguments.delta","item_id":"fc","output_index":1,"delta":"\"文\"}"}),
        json!({"type":"response.function_call_arguments.done","output_index":1,"arguments":done["arguments"]}),
        json!({"type":"response.output_item.done","output_index":1,"item":done}),
        json!({"type":"response.completed","response":{"status":"completed","usage":{
          "input_tokens":42,"input_tokens_details":{"cached_tokens":10},
          "output_tokens":12,"output_tokens_details":{"reasoning_tokens":3}}}}),
    ]
}

fn gemini_events() -> Vec<Value> {
    vec![
        json!({"candidates":[{"content":{"parts":[{"thought":true,"text":"思"},{"text":"好","thoughtSignature":"signed-text"}]}}]}),
        json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"read","args":{"file":"文"}},"thoughtSignature":"signed-call"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":42,"candidatesTokenCount":9,"thoughtsTokenCount":3,"cachedContentTokenCount":10}}),
    ]
}

fn sse(data: &[Value]) -> String {
    data.iter().map(|v| format!("data: {v}\n\n")).collect()
}

#[tokio::test]
async fn http_health_uses_the_requested_effort_in_all_four_formats() -> Test {
    use ReasoningEffort::{High, Low, Off, XHigh};

    let _guard = HEALTH_TESTS.lock().await;
    let client = ByokClient::new()?;
    let mut health = ByokSseDecoder::subscribe_health();
    for format in FORMATS {
        let response = match format {
            ProviderFormat::OpenAiCompatible => {
                sse(&[json!({"choices":[],"usage":{
                    "completion_tokens":500,"completion_tokens_details":{"reasoning_tokens":0}
                }})])
                    + "data: [DONE]\n\n"
            }
            ProviderFormat::OpenAiResponses => sse(&[json!({
                "type":"response.completed","response":{"usage":{
                    "output_tokens":500,"output_tokens_details":{"reasoning_tokens":0}
                }}
            })]),
            ProviderFormat::Anthropic => sse(&[
                json!({"type":"message_delta","usage":{"output_tokens":500,"reasoning_tokens":0}}),
                json!({"type":"message_stop"}),
            ]),
            ProviderFormat::Gemini => sse(&[json!({
                "candidates":[{"finishReason":"STOP"}],
                "usageMetadata":{"candidatesTokenCount":500,"thoughtsTokenCount":0}
            })]),
        };
        for effort in [Low, High, Off, XHigh] {
            let (base, wire, server) = start_server(200, vec![response.as_bytes().to_vec()], false);
            let mut chat = request(chat_endpoint(format, &base)?, format);
            chat.max_tokens = 16384;
            chat.reasoning_effort = Some(effort);
            let mut stream = client.open_stream(chat, CancellationToken::new()).await?;
            let Some(ProviderEvent::Usage(usage)) = stream.next_event().await? else {
                panic!("missing usage");
            };
            assert_eq!(usage.output_tokens, Some(500));
            // Anthropic's extension is diagnostic only.
            assert_eq!(
                usage.reasoning_tokens,
                (format != ProviderFormat::Anthropic).then_some(0)
            );
            assert!(matches!(
                stream.next_event().await?,
                Some(ProviderEvent::Finished { .. })
            ));
            assert!(stream.next_event().await?.is_none());

            let captured = wire.recv_timeout(Duration::from_secs(2))?;
            server.join().expect("provider");
            assert!(captured.starts_with("POST "));
            let body = captured.split_once("\r\n\r\n").expect("request").1;
            assert!(!body.contains("\"top_p\"") && !body.contains("\"topP\""));
            if matches!(effort, High | XHigh) {
                assert_eq!(
                    health.try_recv(),
                    Ok((format, json!({"signal":"ReasoningCollapsed"}))),
                    "{format:?} {effort:?}"
                );
            }
            assert!(health.is_empty(), "{format:?} {effort:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn structured_streams_replay_signed_tools_and_meter_once_across_two_http_steps() -> Test {
    let client = ByokClient::new()?;
    for format in [ProviderFormat::Gemini, ProviderFormat::OpenAiResponses] {
        let gemini = format == ProviderFormat::Gemini;
        let mut tools = ToolConversation::new(format);
        tools.define("read", "fixture", json!({"type":"object"}));
        let mut prefix = None;
        for step in 0..2 {
            let data = match (gemini, step) {
                (true, 0) => gemini_events(),
                (false, 0) => response_events(),
                (true, _) => vec![
                    json!({"candidates":[{"content":{"parts":[{"text":"好"}]},"finishReason":"STOP"}]}),
                ],
                (false, _) => vec![
                    json!({"type":"response.output_text.delta","delta":"好"}),
                    json!({"type":"response.completed","response":{}}),
                ],
            };
            let data = sse(&data);
            let cut = data.find('好').expect("utf8") + 1;
            let (base, wire, server) = start_server(
                200,
                split_chunks(data.as_bytes(), &[2, cut, cut + 1]),
                false,
            );
            let mut chat = request(chat_endpoint(format, &base)?, format);
            chat.system = Some("规则".into());
            chat.max_tokens = 8192;
            chat.reasoning_effort = Some(ReasoningEffort::High);
            let prepared = chat.prepare_step(&tools, None, false)?;
            assert_eq!(
                prefix.get_or_insert(prepared.prefix.as_hex()),
                &prepared.prefix.as_hex()
            );
            let mut stream = prepared.open(&client, CancellationToken::new()).await?;
            let mut events = Vec::new();
            while let Some(event) = stream.next_event().await? {
                events.push(event);
            }
            let captured = wire.recv_timeout(Duration::from_secs(2))?;
            server.join().expect("step");
            check_auth(&captured, format);
            let body: Value =
                serde_json::from_str(captured.split_once("\r\n\r\n").expect("request").1)?;
            assert!(body.get("top_p").is_none());
            assert!(body["generationConfig"].get("topP").is_none());
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e,ProviderEvent::TextDelta(text) if text=="好"))
            );
            assert!(
                matches!(events.last(),Some(ProviderEvent::Finished{reason:Some(r)}) if r=="stop")
            );
            if gemini {
                assert!(
                    captured
                        .starts_with("POST /stream/models/model-1:streamGenerateContent?alt=sse ")
                );
                assert_eq!(body["systemInstruction"]["parts"][0]["text"], "规则");
                assert_eq!(
                    body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
                    4096
                );
                assert_eq!(body["tools"][0]["functionDeclarations"][0]["name"], "read");
                if step == 1 {
                    let parts = &body["contents"][1]["parts"];
                    assert_eq!(parts[1]["thoughtSignature"], "signed-text");
                    assert_eq!(parts[2]["thoughtSignature"], "signed-call");
                    let result = &body["contents"][2]["parts"][0]["functionResponse"];
                    assert_eq!(result["response"]["output"], "摘要");
                    assert!(result.get("id").is_none());
                }
            } else {
                assert!(captured.starts_with("POST /stream/responses "));
                assert_eq!(body["instructions"], "规则");
                assert_eq!(body["reasoning"], json!({"effort":"high","summary":"auto"}));
                assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
                assert_eq!(body["tools"][0]["name"], "read");
                if step == 1 {
                    assert_eq!(body["input"][1]["encrypted_content"], "opaque-fixture");
                    assert_eq!(body["input"][2]["call_id"], "call");
                    assert_eq!(
                        body["input"][3],
                        json!({"type":"function_call_output","call_id":"call","output":"摘要"})
                    );
                }
            }
            if step == 0 {
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e,ProviderEvent::ThinkingDelta(s) if s=="思"))
                );
                let mut rounds = 0;
                let mut measured = 0;
                for event in events {
                    match event {
                        ProviderEvent::Usage(u) => {
                            assert_eq!(
                                (u.input_tokens, u.cache_read_tokens, u.uncached_tokens),
                                (Some(42), Some(10), Some(32))
                            );
                            assert_eq!((u.output_tokens, u.reasoning_tokens), (Some(12), Some(3)));
                            measured += 1;
                        }
                        ProviderEvent::ToolRound(round) => {
                            rounds += 1;
                            assert_eq!(round.calls.len(), 1);
                            assert_eq!(round.calls[0].id, if gemini { "gemini-0" } else { "call" });
                            assert_eq!(round.calls[0].arguments, json!({"file":"文"}));
                            tools.append(round, vec![(true, "结果".into())])?;
                            tools.remember_summary(
                                0,
                                "摘要".into(),
                                Arc::new(AtomicBool::new(true)),
                            )?;
                            tools.compact_requested()?;
                        }
                        _ => {}
                    }
                }
                assert_eq!((measured, rounds), (1, 1));
            }
        }
    }
    Ok(())
}

fn decode(format: ProviderFormat, data: &[Value]) -> Result<Vec<ProviderEvent>, ByokError> {
    let mut decoder = ByokSseDecoder::new(
        format,
        StreamMetadata {
            request_id: "r".into(),
            provider: "p".into(),
            model: "m".into(),
            role: ModelRole::Executor,
        },
    );
    let mut events = Vec::new();
    for byte in sse(data).as_bytes() {
        events.extend(decoder.push(std::slice::from_ref(byte))?);
    }
    events.extend(decoder.finish()?);
    Ok(events)
}

#[test]
fn incomplete_or_contradictory_streams_cannot_release_a_tool_round() -> Test {
    let responses = ProviderFormat::OpenAiResponses;
    let mut inconsistent = response_events();
    inconsistent[8]["item"]["name"] = json!("other");
    assert!(decode(responses, &inconsistent).is_err());
    let mut missing = response_events();
    missing.remove(8);
    assert!(decode(responses, &missing).is_err());
    for kind in ["response.incomplete", "response.failed"] {
        let mut data = response_events();
        data.last_mut().expect("end")["type"] = json!(kind);
        let events = decode(responses, &data)?;
        assert!(matches!(events.last(), Some(ProviderEvent::Error { .. })));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ProviderEvent::ToolRound(_)))
        );
        assert!(events.iter().any(|e| matches!(e, ProviderEvent::Usage(_))));
    }
    let mut data = gemini_events();
    data[1]["candidates"][0]["finishReason"] = json!("MAX_TOKENS");
    assert!(matches!(
        decode(ProviderFormat::Gemini, &data)?.last(),
        Some(ProviderEvent::Error { .. })
    ));
    data[1]["usageMetadata"]["thoughtsTokenCount"] = json!(u32::MAX);
    assert!(decode(ProviderFormat::Gemini, &data).is_err());
    Ok(())
}

#[tokio::test]
async fn retry_backoff_respects_cancellation_before_the_next_attempt() -> Test {
    let (url, wire, server) = start_server(503, vec![], false);
    let client = ByokClient::new()?;
    let chat = request(url, ProviderFormat::OpenAiResponses);
    let prepared = chat.prepare_step(&ToolConversation::new(chat.format), None, false)?;
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    let cancel = async move {
        tokio::task::spawn_blocking(move || {
            wire.recv_timeout(Duration::from_secs(2))
                .expect("first attempt");
            server.join().expect("HTTP 503");
        })
        .await
        .expect("worker");
        tokio::time::sleep(Duration::from_millis(25)).await;
        stop.cancel();
    };
    let (opening, ()) = tokio::join!(prepared.open_with_retry(&client, cancellation), cancel);
    assert!(matches!(opening, Err(ByokError::Cancelled)));
    Ok(())
}

#[tokio::test]
async fn stateless_responses_only_replay_portable_reasoning() -> Test {
    let format = ProviderFormat::OpenAiResponses;
    let client = ByokClient::new()?;
    for encrypted in [Value::Null, json!("  "), json!("opaque")] {
        let mut frames = response_events();
        frames[2]["item"]["status"] = json!("completed");
        frames[2]["item"]["encrypted_content"] = encrypted.clone();
        for event in ["response.output_item.added", "response.output_item.done"] {
            frames.insert(frames.len()-1, json!({"type":event,"output_index":2,"item":{"type":"web_search_call","id":"search"}}));
        }
        let mut tools = ToolConversation::new(format);
        for event in decode(format, &frames)? {
            if let ProviderEvent::ToolRound(round) = event {
                tools.append(round, vec![(true, "ok".into())])?;
            }
        }
        let (url, wire, server) = start_server(
            200,
            vec![sse(&[json!({"type":"response.completed","response":{}})]).into_bytes()],
            false,
        );
        let mut chat = request(url, format);
        chat.reasoning_effort = None;
        let mut stream = chat
            .prepare_step(&tools, None, false)?
            .open(&client, CancellationToken::new())
            .await?;
        assert!(matches!(
            stream.next_event().await?,
            Some(ProviderEvent::Finished { .. })
        ));
        let captured = wire.recv_timeout(Duration::from_secs(2))?;
        server.join().expect("response");
        let body: Value =
            serde_json::from_str(captured.split_once("\r\n\r\n").expect("request").1)?;
        assert!(body.get("include").is_none());
        let items = body["input"].as_array().expect("input");
        let keep = encrypted == "opaque";
        assert_eq!(items.len(), 3 + usize::from(keep));
        if keep {
            assert_eq!(items[1]["encrypted_content"], encrypted);
            assert!(items[1].get("status").is_none());
        }
        assert_eq!(items[items.len() - 2]["call_id"], "call");
        assert_eq!(items[items.len() - 1]["type"], "function_call_output");
    }
    Ok(())
}
