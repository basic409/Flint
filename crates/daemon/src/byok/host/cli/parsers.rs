//! Incremental decoding of untrusted CLI stdout. Usage is informational only.
use serde_json::Value;
use std::collections::HashMap;

mod record;
pub(super) use record::Record;

const MAX_LINE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CliStreamDialect {
    CodexJsonl,
    ClaudeCodeStreamJson,
    AntigravityJsonl,
    PlainText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliStreamEvent {
    SessionStarted {
        session_id: String,
    },
    ThinkingDelta(String),
    TextDelta(String),
    ToolStarted {
        call_id: Option<String>,
        name: String,
        summary: String,
    },
    ToolCompleted {
        call_id: Option<String>,
        name: String,
        summary: String,
        success: bool,
    },
    UsageUpdated {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cached_input_tokens: Option<u64>,
    },
    TurnCompleted {
        final_text: Option<String>,
    },
    Error(String),
}

use CliStreamEvent::*;

pub(crate) struct CliStreamParser {
    dialect: CliStreamDialect,
    line: Vec<u8>,
    discarding: bool,
    // Display streams can recover from noise. A role that can propose host
    // tools must never join answer fragments across a damaged record.
    pub(super) malformed: bool,
    session_id: Option<String>,
    text: String,
    // Claude and Gemini results can omit the name, even for parallel calls.
    tools: HashMap<String, String>,
}

impl CliStreamParser {
    pub(crate) fn new(dialect: CliStreamDialect) -> Self {
        Self {
            dialect,
            line: Vec::new(),
            discarding: false,
            malformed: false,
            session_id: None,
            text: String::new(),
            tools: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Concatenated text deltas. A result can repeat the entire answer.
    pub(crate) fn accumulated_text(&self) -> &str {
        &self.text
    }

    /// Buffer up to 512 KiB of JSON plus a possible CR. Skip an oversized
    /// record through its LF so a suffix can never become a new event.
    pub(crate) fn push_chunk(&mut self, bytes: &[u8]) -> Vec<CliStreamEvent> {
        let mut events = Vec::new();
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            let terminated = part.ends_with(b"\n");
            if self.dialect == CliStreamDialect::PlainText {
                self.append_plain(part, &mut events);
            } else if !self.discarding {
                let body = part.strip_suffix(b"\n").unwrap_or(part);
                // The CR might be the last byte in the previous chunk.
                let trailing_cr = body.last().or(self.line.last()) == Some(&b'\r');
                if self.line.len() + body.len() > MAX_LINE_BYTES + usize::from(trailing_cr) {
                    self.line.clear();
                    self.discarding = true;
                    events.push(Error(format!(
                        "CLI JSON line exceeds {MAX_LINE_BYTES} bytes"
                    )));
                } else {
                    self.line.extend_from_slice(body);
                }
            }
            if terminated {
                self.flush(&mut events);
            }
        }
        events
    }

    pub(crate) fn finish(&mut self) -> Vec<CliStreamEvent> {
        let mut events = Vec::new();
        self.flush(&mut events);
        self.tools.clear();
        events
    }

    // Preserve line endings and blank lines. On long lines carry an incomplete
    // UTF-8 character into the next delta instead of dropping the whole line.
    fn append_plain(&mut self, mut bytes: &[u8], events: &mut Vec<CliStreamEvent>) {
        while bytes.len() > MAX_LINE_BYTES - self.line.len() {
            let (head, rest) = bytes.split_at(MAX_LINE_BYTES - self.line.len());
            self.line.extend_from_slice(head);
            // At most three bytes can be pending. Check only the suffix so
            // earlier invalid bytes cannot mask a split character.
            let mut end = self.line.len();
            for len in 1..=3 {
                if str::from_utf8(&self.line[end - len..]).is_err_and(|e| e.error_len().is_none()) {
                    end -= len;
                    break;
                }
            }
            let text = String::from_utf8_lossy(&self.line[..end]);
            self.malformed |= matches!(text, std::borrow::Cow::Owned(_));
            let text = text.into_owned();
            self.line.drain(..end);
            self.text_delta(text, events);
            bytes = rest;
        }
        self.line.extend_from_slice(bytes);
    }

    fn flush(&mut self, events: &mut Vec<CliStreamEvent>) {
        self.discarding = false;
        if self.line.is_empty() {
            return;
        }
        if self.dialect == CliStreamDialect::PlainText {
            let text = String::from_utf8_lossy(&self.line);
            self.malformed |= matches!(text, std::borrow::Cow::Owned(_));
            self.text_delta(text.into_owned(), events);
        } else if let Ok(Record(value)) = serde_json::from_slice(&self.line)
            && let Some(kind) = value["type"].as_str()
        {
            match self.dialect {
                CliStreamDialect::CodexJsonl => self.codex(kind, &value, events),
                CliStreamDialect::ClaudeCodeStreamJson => self.claude(kind, &value, events),
                CliStreamDialect::AntigravityJsonl => self.antigravity(kind, &value, events),
                CliStreamDialect::PlainText => {}
            }
        } else if !self.line.iter().all(u8::is_ascii_whitespace) {
            self.malformed = true;
        }
        self.line.clear();
    }

    fn session(&mut self, id: &Value, events: &mut Vec<CliStreamEvent>) {
        if let Some(id) = id.as_str().filter(|id| !id.trim().is_empty()) {
            self.tools.clear();
            self.session_id = Some(id.to_owned());
            events.push(SessionStarted {
                session_id: id.to_owned(),
            });
        }
    }

    fn text_delta(&mut self, text: String, events: &mut Vec<CliStreamEvent>) {
        if !text.is_empty() {
            self.text.push_str(&text);
            events.push(TextDelta(text));
        }
    }

    fn codex(&mut self, kind: &str, row: &Value, events: &mut Vec<CliStreamEvent>) {
        match kind {
            "thread.started" => self.session(&row["thread_id"], events),
            "item.started" | "item.completed" => {
                let item = &row["item"];
                let completed = kind == "item.completed";
                match item["type"].as_str() {
                    // Text items are snapshots. Only publish their final contents.
                    Some("reasoning") if completed => thinking(item, events),
                    Some("agent_message") if completed => {
                        if let Some(text) = item["text"].as_str().filter(|s| !s.trim().is_empty()) {
                            self.text_delta(text.to_owned(), events);
                        } else {
                            // Never promote earlier commentary to a final role answer.
                            self.malformed = true;
                        }
                    }
                    Some(tool @ ("command_execution" | "file_change" | "mcp_tool_call")) => {
                        events.push(codex_tool(item, tool, completed));
                    }
                    Some("error") if completed => events.push(error(item)),
                    // In particular, tool_call(exec) wraps command_execution.
                    // Only the native command item owns the tool lifecycle.
                    _ => {}
                }
            }
            "turn.completed" => {
                usage(row, events);
                events.push(TurnCompleted { final_text: None });
            }
            "error" | "turn.failed" => events.push(error(row)),
            _ => {}
        }
    }

    fn claude(&mut self, kind: &str, row: &Value, events: &mut Vec<CliStreamEvent>) {
        match kind {
            "system" if row["subtype"] == "init" => self.session(&row["session_id"], events),
            "assistant" | "user" => {
                let Some(blocks) = row["message"]["content"].as_array() else {
                    return;
                };
                for block in blocks {
                    match (kind, block["type"].as_str()) {
                        ("assistant", Some("text")) => {
                            if let Some(text) = block["text"].as_str() {
                                self.text_delta(text.to_owned(), events);
                            }
                        }
                        ("assistant", Some("thinking")) => thinking(block, events),
                        ("assistant", Some("tool_use")) => self.tool_use(block, events),
                        ("user", Some("tool_result")) => self.tool_result(block, events),
                        _ => {}
                    }
                }
            }
            "result" => self.result(row, events),
            "error" => events.push(error(row)),
            _ => {}
        }
    }

    fn antigravity(&mut self, kind: &str, row: &Value, events: &mut Vec<CliStreamEvent>) {
        match kind {
            "init" => self.session(&row["session_id"], events),
            "message" | "content"
                if matches!(row["role"].as_str(), None | Some("assistant" | "model")) =>
            {
                // Gemini uses a boolean delta flag alongside string content.
                if let Some(text) = field(row, &["content", "text", "delta"])
                    .or_else(|| field(&row["delta"], &["text", "content"]))
                {
                    self.text_delta(text.to_owned(), events);
                }
            }
            "thought" | "reasoning" => thinking(row, events),
            "tool_use" => self.tool_use(row, events),
            "tool_result" => self.tool_result(row, events),
            "stats" | "usage" => usage(row, events),
            "result" => self.result(row, events),
            "error" => events.push(error(row)),
            _ => {}
        }
    }

    fn tool_use(&mut self, block: &Value, events: &mut Vec<CliStreamEvent>) {
        let Some(name) = field(block, &["tool_name", "name"]) else {
            return;
        };
        let id = field(block, &["tool_id", "id", "call_id"]);
        if let Some(id) = id {
            self.tools.insert(id.to_owned(), name.to_owned());
        }
        let input = block.get("parameters").unwrap_or(&block["input"]);
        let detail = field(
            input,
            &[
                "command",
                "file_path",
                "path",
                "pattern",
                "query",
                "description",
            ],
        )
        .or_else(|| input.as_str())
        .unwrap_or(name);
        events.push(ToolStarted {
            call_id: id.map(str::to_owned),
            name: name.to_owned(),
            summary: summary(detail),
        });
    }

    fn tool_result(&mut self, block: &Value, events: &mut Vec<CliStreamEvent>) {
        let id = field(block, &["tool_use_id", "tool_id", "call_id", "id"]);
        let name = id
            .and_then(|id| self.tools.remove(id))
            .or_else(|| field(block, &["tool_name", "name"]).map(str::to_owned))
            .unwrap_or_else(|| "tool".to_owned());
        let detail = content(&block["content"])
            .or_else(|| field(block, &["output", "result"]))
            .or_else(|| content(&block["error"]))
            .unwrap_or(&name);
        events.push(ToolCompleted {
            call_id: id.map(str::to_owned),
            summary: summary(detail),
            name,
            success: !failed(block),
        });
    }

    fn result(&mut self, row: &Value, events: &mut Vec<CliStreamEvent>) {
        self.tools.clear();
        usage(row, events);
        if failed(row)
            || row["subtype"]
                .as_str()
                .is_some_and(|s| s.starts_with("error"))
        {
            events.push(error(row));
        } else {
            let final_text = field(row, &["result", "final_text", "text", "content"]);
            events.push(TurnCompleted {
                final_text: final_text.map(str::to_owned),
            });
        }
    }
}

fn field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| value[*key].as_str())
}

fn content(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| field(value, &["text", "message"]))
        .or_else(|| {
            value
                .as_array()?
                .iter()
                .find_map(|block| block.as_str().or_else(|| block["text"].as_str()))
        })
}

fn thinking(value: &Value, events: &mut Vec<CliStreamEvent>) {
    // Prefer the provider's display summary over the underlying reasoning.
    if let Some(summary) = content(&value["summary"]).filter(|text| !text.trim().is_empty()) {
        events.push(ThinkingDelta(summary.to_owned()));
        return;
    }
    if let Some(text) = field(
        value,
        &[
            "thinking",
            "thought",
            "reasoning",
            "text",
            "content",
            "delta",
        ],
    )
    .filter(|text| !text.is_empty())
    {
        events.push(ThinkingDelta(text.to_owned()));
    }
}

fn error(row: &Value) -> CliStreamEvent {
    let message = content(&row["error"])
        .or_else(|| content(&row["errors"]))
        .or_else(|| field(row, &["message", "result", "subtype", "type"]))
        .unwrap_or("CLI error");
    Error(message.to_owned())
}

fn failed(value: &Value) -> bool {
    value["is_error"] == true
        || value["success"] == false
        || (!value["error"].is_null() && value["error"] != false)
        || matches!(
            value["status"].as_str(),
            Some("error" | "failed" | "failure" | "cancelled" | "declined")
        )
}

fn usage(row: &Value, events: &mut Vec<CliStreamEvent>) {
    let value = row.get("usage").or_else(|| row.get("stats")).unwrap_or(row);
    let count = |keys: &[&str]| keys.iter().find_map(|key| value[*key].as_u64());
    let input_tokens = count(&["input_tokens", "input", "prompt_tokens"]);
    let output_tokens = count(&["output_tokens", "output", "completion_tokens"]);
    let cached_input_tokens = count(&[
        "cached_input_tokens",
        "cache_read_input_tokens",
        "cached_tokens",
        "cached",
    ]);
    if input_tokens.is_some() || output_tokens.is_some() || cached_input_tokens.is_some() {
        events.push(UsageUpdated {
            input_tokens,
            output_tokens,
            cached_input_tokens,
        });
    }
}

// Use short display hints instead of serializing tool inputs or results wholesale.
fn summary(text: &str) -> String {
    let text = text.trim().lines().next().unwrap_or_default();
    text[..text.floor_char_boundary(256)].to_owned()
}

fn codex_tool(item: &Value, kind: &str, completed: bool) -> CliStreamEvent {
    let call_id = field(item, &["id", "call_id"]).map(str::to_owned);
    let name = item["tool"].as_str().unwrap_or(kind).to_owned();
    let detail = match kind {
        "command_execution" => item["command"].as_str(),
        "file_change" => item["changes"][0]["path"].as_str(),
        _ => item["server"].as_str(),
    }
    .unwrap_or(&name);
    if !completed {
        return ToolStarted {
            call_id,
            summary: summary(detail),
            name,
        };
    }
    let output = content(&item["error"])
        .or_else(|| item["aggregated_output"].as_str())
        .or_else(|| content(&item["result"]["content"]))
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(detail);
    ToolCompleted {
        call_id,
        summary: summary(output),
        name,
        success: !failed(item)
            && item["exit_code"].as_i64().is_none_or(|code| code == 0)
            && item["result"]["isError"] != true,
    }
}

#[cfg(test)]
mod tests {
    use super::CliStreamDialect::*;
    use super::*;

    // Check both a single read and the most fragmented stream possible, including
    // a split within each multi-byte character and between CR and LF.
    fn check_stream(
        dialect: CliStreamDialect,
        input: &str,
        expected: &[CliStreamEvent],
        session: Option<&str>,
        text: &str,
    ) {
        for width in [input.len(), 1] {
            let mut parser = CliStreamParser::new(dialect);
            let mut events = Vec::new();
            for chunk in input.as_bytes().chunks(width) {
                events.extend(parser.push_chunk(chunk));
            }
            events.extend(parser.finish());
            assert_eq!(events, expected, "chunk width {width}");
            assert_eq!(parser.session_id(), session);
            assert_eq!(parser.accumulated_text(), text);
            assert!(parser.finish().is_empty());
        }
    }

    fn start(id: &str, name: &str, detail: &str) -> CliStreamEvent {
        ToolStarted {
            call_id: Some(id.into()),
            name: name.into(),
            summary: detail.into(),
        }
    }

    fn done(id: &str, name: &str, detail: &str, success: bool) -> CliStreamEvent {
        ToolCompleted {
            call_id: Some(id.into()),
            name: name.into(),
            summary: detail.into(),
            success,
        }
    }

    #[test]
    fn ambiguous_or_empty_final_message_cannot_promote_earlier_commentary() {
        for item in [
            r#"{"type":"agent_message","text":""}"#,
            r#"{"type":"agent_message"}"#,
            r#"{"type":"agent_message","text":"one","te\u0078t":"two"}"#,
        ] {
            let mut parser = CliStreamParser::new(CodexJsonl);
            parser.push_chunk(b"{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"draft\"}}\n");
            parser.push_chunk(
                format!("{{\"type\":\"item.completed\",\"item\":{item}}}\n").as_bytes(),
            );
            parser.push_chunk(b"{\"type\":\"turn.completed\"}\n");
            assert!(parser.malformed);
        }
    }

    #[test]
    fn codex_uses_native_items_once_even_with_exec_wrappers() {
        let input = [
            r#"{"type":"thread.started","thread_id":"thread-a"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.started","item":{"type":"reasoning","id":"r","text":""}}"#,
            r#"{"type":"item.completed","item":{"type":"reasoning","id":"r","text":"检查"}}"#,
            r#"{"type":"item.started","item":{"type":"tool_call","name":"exec","id":"wrap"}}"#,
            r#"{"type":"item.started","item":{"type":"command_execution","id":"c","command":"pwd","status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"type":"command_execution","id":"c","command":"pwd","aggregated_output":"work\n","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"type":"tool_call","name":"exec","id":"wrap"}}"#,
            r#"{"type":"item.started","item":{"type":"file_change","id":"f","changes":[{"kind":"add","path":"a.rs"}]}}"#,
            r#"{"type":"item.completed","item":{"type":"file_change","id":"f","changes":[{"kind":"add","path":"a.rs"}],"status":"failed"}}"#,
            r#"{"type":"item.started","item":{"type":"mcp_tool_call","id":"m","server":"local","tool":"list"}}"#,
            r#"{"type":"item.completed","item":{"type":"mcp_tool_call","id":"m","server":"local","tool":"list","result":{"content":[{"type":"text","text":"empty"}]},"error":null}}"#,
            r#"{"type":"item.started","item":{"type":"agent_message","id":"a","text":"好"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","id":"a","text":"好"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":9,"output_tokens":4,"cached_input_tokens":3}}"#,
        ].join("\r\n");
        check_stream(
            CodexJsonl,
            &input,
            &[
                SessionStarted {
                    session_id: "thread-a".into(),
                },
                ThinkingDelta("检查".into()),
                start("c", "command_execution", "pwd"),
                done("c", "command_execution", "work", true),
                start("f", "file_change", "a.rs"),
                done("f", "file_change", "a.rs", false),
                start("m", "list", "local"),
                done("m", "list", "empty", true),
                TextDelta("好".into()),
                UsageUpdated {
                    input_tokens: Some(9),
                    output_tokens: Some(4),
                    cached_input_tokens: Some(3),
                },
                TurnCompleted { final_text: None },
            ],
            Some("thread-a"),
            "好",
        );
    }

    #[test]
    fn codex_reports_nonzero_exit_and_nested_turn_errors() {
        let input = r#"{"type":"item.completed","item":{"type":"command_execution","id":"c","command":"check","exit_code":2}}
{"type":"error","message":"interrupted"}
{"type":"turn.failed","error":{"message":"failed"}}"#;
        check_stream(
            CodexJsonl,
            input,
            &[
                done("c", "command_execution", "check", false),
                Error("interrupted".into()),
                Error("failed".into()),
            ],
            None,
            "",
        );
    }

    #[test]
    fn claude_matches_parallel_tools_by_id_and_keeps_the_final_answer_separate() {
        let input = r#"{"type":"system","subtype":"init","session_id":"chat-b"}
{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"计划"},{"type":"text","text":"第"},{"type":"tool_use","name":"Read","id":"a","input":{"file_path":"file.rs"}},{"type":"tool_use","name":"Find","id":"b","input":{"pattern":"foo"}}]}}
{"type":"user","message":{"content":[{"type":"text","text":"user prompt"},{"type":"tool_result","tool_use_id":"b","is_error":true,"content":"missing"},{"type":"tool_result","tool_use_id":"a","content":[{"type":"text","text":"found"}]}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"一行"}]}}
{"type":"result","subtype":"success","result":"第一行","usage":{"input_tokens":8,"cache_read_input_tokens":2,"output_tokens":5},"is_error":false}"#;
        check_stream(
            ClaudeCodeStreamJson,
            input,
            &[
                SessionStarted {
                    session_id: "chat-b".into(),
                },
                ThinkingDelta("计划".into()),
                TextDelta("第".into()),
                start("a", "Read", "file.rs"),
                start("b", "Find", "foo"),
                done("b", "Find", "missing", false),
                done("a", "Read", "found", true),
                TextDelta("一行".into()),
                UsageUpdated {
                    input_tokens: Some(8),
                    output_tokens: Some(5),
                    cached_input_tokens: Some(2),
                },
                TurnCompleted {
                    final_text: Some("第一行".into()),
                },
            ],
            Some("chat-b"),
            "第一行",
        );
    }

    #[test]
    fn claude_failed_result_keeps_partial_usage_without_completing() {
        check_stream(
            ClaudeCodeStreamJson,
            r#"{"type":"result","is_error":true,"result":"aborted","usage":{"input_tokens":0}}"#,
            &[
                UsageUpdated {
                    input_tokens: Some(0),
                    output_tokens: None,
                    cached_input_tokens: None,
                },
                Error("aborted".into()),
            ],
            None,
            "",
        );
    }

    #[test]
    fn gemini_ignores_user_echo_and_decodes_assistant_deltas_tools_and_stats() {
        let input = r#"{"type":"init","session_id":"chat-c"}
{"type":"message","role":"user","content":"prompt"}
{"type":"thought","content":"思考"}
{"type":"message","role":"assistant","content":"结果","delta":true}
{"type":"tool_use","tool_name":"read_file","tool_id":"t","parameters":{"path":"lib.rs"}}
{"type":"tool_result","tool_id":"t","output":"ok","status":"success"}
{"type":"reasoning","text":"继续"}
{"type":"content","delta":"！"}
{"type":"result","status":"success","stats":{"input_tokens":5,"output_tokens":4,"cached":1}}"#;
        check_stream(
            AntigravityJsonl,
            input,
            &[
                SessionStarted {
                    session_id: "chat-c".into(),
                },
                ThinkingDelta("思考".into()),
                TextDelta("结果".into()),
                start("t", "read_file", "lib.rs"),
                done("t", "read_file", "ok", true),
                ThinkingDelta("继续".into()),
                TextDelta("！".into()),
                UsageUpdated {
                    input_tokens: Some(5),
                    output_tokens: Some(4),
                    cached_input_tokens: Some(1),
                },
                TurnCompleted { final_text: None },
            ],
            Some("chat-c"),
            "结果！",
        );
    }

    #[test]
    fn antigravity_accepts_standalone_counters_and_failure_shapes() {
        let input = r#"{"type":"stats","stats":{"input":7}}
{"type":"usage","output_tokens":4,"cached_tokens":2}
{"type":"tool_result","tool_id":"t","tool_name":"read","status":"error","error":{"message":"missing"}}
{"type":"error","message":"retry"}
{"type":"result","status":"error","error":{"message":"stopped"}}"#;
        check_stream(
            AntigravityJsonl,
            input,
            &[
                UsageUpdated {
                    input_tokens: Some(7),
                    output_tokens: None,
                    cached_input_tokens: None,
                },
                UsageUpdated {
                    input_tokens: None,
                    output_tokens: Some(4),
                    cached_input_tokens: Some(2),
                },
                done("t", "read", "missing", false),
                Error("retry".into()),
                Error("stopped".into()),
            ],
            None,
            "",
        );
    }

    #[test]
    fn plain_text_preserves_whitespace_line_endings_and_unterminated_tail() {
        let input = "  你好 🦀\r\n\n{\"type\":\"error\"}\n尾 ";
        check_stream(
            PlainText,
            input,
            &[
                TextDelta("  你好 🦀\r\n".into()),
                TextDelta("\n".into()),
                TextDelta("{\"type\":\"error\"}\n".into()),
                TextDelta("尾 ".into()),
            ],
            None,
            input,
        );
    }

    #[test]
    fn arbitrary_splits_publish_complete_lines_before_finish() {
        let line = "{\"type\":\"init\",\"session_id\":\"会话\"}\r\n";
        let input = format!("{line}{{\"type\":\"message\",\"content\":\"中文\"}}");
        for split in 0..=input.len() {
            let mut parser = CliStreamParser::new(AntigravityJsonl);
            let (left, right) = input.as_bytes().split_at(split);
            let mut events = parser.push_chunk(left);
            assert_eq!(events.is_empty(), split < line.len());
            assert!(parser.push_chunk(&[]).is_empty());
            events.extend(parser.push_chunk(right));
            assert_eq!(
                events,
                [SessionStarted {
                    session_id: "会话".into()
                }]
            );
            assert_eq!(parser.session_id(), Some("会话"));
            assert_eq!(parser.accumulated_text(), "");
            assert_eq!(parser.finish(), [TextDelta("中文".into())]);
            assert_eq!(parser.accumulated_text(), "中文");
        }
    }

    #[test]
    fn malformed_json_unknown_events_and_invalid_bytes_do_not_poison_later_lines() {
        for dialect in [CodexJsonl, ClaudeCodeStreamJson, AntigravityJsonl] {
            let mut parser = CliStreamParser::new(dialect);
            assert!(
                parser
                    .push_chunk(b"\xff\nnoise\r\n\n{bad\nnull\n[]\n")
                    .is_empty()
            );
            assert!(
                parser
                    .push_chunk(
                        br#"{"type":"new","content":"skip"}
{"type":"item.completed","item":42}
{"type":"assistant","message":{"content":[null]}}
{"type":"message","content":false}
{"type":"usage","input_tokens":-1,"output_tokens":"many"}
"#
                    )
                    .is_empty()
            );
            assert_eq!(
                parser.push_chunk(b"{\"type\":\"error\",\"message\":\"known\"}\n{"),
                [Error("known".into())]
            );
            assert!(parser.finish().is_empty());
            assert!(parser.accumulated_text().is_empty());
        }
    }

    #[test]
    fn json_limit_excludes_the_delimiter_even_when_crlf_is_split() {
        let row = br#"{"type":"init","session_id":"full"}"#;
        let mut line = vec![b' '; MAX_LINE_BYTES - row.len()];
        line.extend_from_slice(row);
        for delimiter in [b"\n".as_slice(), b"\r\n"] {
            let mut parser = CliStreamParser::new(AntigravityJsonl);
            assert!(parser.push_chunk(&line).is_empty());
            for byte in delimiter {
                let events = parser.push_chunk(&[*byte]);
                if *byte == b'\n' {
                    assert_eq!(
                        events,
                        [SessionStarted {
                            session_id: "full".into()
                        }]
                    );
                } else {
                    assert!(events.is_empty());
                }
            }
        }
    }

    #[test]
    fn oversized_json_discards_the_whole_line_once_then_recovers() {
        let mut parser = CliStreamParser::new(CodexJsonl);
        let limit = vec![b' '; MAX_LINE_BYTES];
        assert!(parser.push_chunk(&limit).is_empty());
        assert!(matches!(parser.push_chunk(b"x").as_slice(), [Error(_)]));
        assert!(parser.line.is_empty());
        assert!(parser.push_chunk(&limit).is_empty());
        let suffix = b"{\"type\":\"error\",\"message\":\"discard\"}\r\n";
        assert!(parser.push_chunk(suffix).is_empty());
        let valid = b"{\"type\":\"thread.started\",\"thread_id\":\"ok\"}\n";
        let mut input = vec![b' '; MAX_LINE_BYTES * 2];
        input.push(b'\n');
        input.extend_from_slice(valid);
        assert!(matches!(
            parser.push_chunk(&input).as_slice(),
            [Error(_), SessionStarted { .. }]
        ));
        assert_eq!(parser.session_id(), Some("ok"));
        assert!(parser.finish().is_empty());
    }

    #[test]
    fn invalid_plain_bytes_do_not_corrupt_a_later_split_character() {
        let mut parser = CliStreamParser::new(PlainText);
        let mut bytes = vec![b'a'; MAX_LINE_BYTES - 2];
        bytes[0] = 0xff;
        bytes.extend_from_slice("中\n".as_bytes());
        let events = parser.push_chunk(&bytes);
        assert!(matches!(&events[..], [TextDelta(_), TextDelta(last)] if last == "中\n"));
        assert_eq!(parser.accumulated_text(), String::from_utf8_lossy(&bytes));
    }

    #[test]
    fn long_plain_line_splits_at_utf8_boundaries_without_losing_text() {
        let mut parser = CliStreamParser::new(PlainText);
        let input = format!(
            "{}中文{}\n尾",
            "a".repeat(MAX_LINE_BYTES - 1),
            "🦀".repeat(MAX_LINE_BYTES / 4)
        );
        let mut events = parser.push_chunk(input.as_bytes());
        events.extend(parser.finish());
        let mut joined = String::new();
        for event in events {
            let TextDelta(part) = event else {
                panic!("expected only text")
            };
            assert!(part.len() <= MAX_LINE_BYTES);
            joined.push_str(&part);
        }
        assert_eq!(joined, input);
        assert_eq!(parser.accumulated_text(), input);
    }
}
