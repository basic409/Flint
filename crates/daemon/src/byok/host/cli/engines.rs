//! Translate untrusted stdout into display-only events. The host owns call
//! IDs, approval, usage identity, budget, cancellation and final task state.
use super::{
    harness::Approval,
    parsers::{CliStreamDialect as Dialect, CliStreamEvent as Event, CliStreamParser},
};
use flint_protocol::{CliEngineKind, ModelRole, Payload, TaskState, Usage};
use std::{collections::VecDeque, io, time::Instant};

const MAX_TEXT: usize = flint_cli_host::ask::MAX_ANSWER;

pub(super) struct Routed {
    pub call: String,
    pub planner: bool,
    pub phase: TaskState,
    pub keys: Vec<flint_core::ApiKey>,
}

pub(super) struct Stream<'a> {
    parser: CliStreamParser,
    kind: CliEngineKind,
    pub(super) usage: Usage,
    digest: [u8; 32],
    answer: String,
    pending: String,
    thinking: String,
    progress_bytes: usize,
    answer_hidden: bool,
    thinking_hidden: bool,
    calls: VecDeque<(Option<String>, String)>,
    count: usize,
    bytes: &'a mut usize,
    complete: bool,
    // Routed answers stay private until validated. Only sanitized summaries
    // and host-labelled activity may be published during the invocation.
    pub(super) routed: Option<Routed>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn clean(text: &str) -> String {
    clean_chunk(text, &[], &mut false)
}

fn clean_chunk(text: &str, keys: &[flint_core::ApiKey], hidden: &mut bool) -> String {
    // Advance multiline redaction even if a control character forces the
    // display to suppress the entire chunk.
    let clean =
        crate::desktop::redact_chunk(&text.replace("\r\n", "\n").replace('\r', ""), keys, hidden);
    if text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
            || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) {
        return "[输出行已隐藏]".into();
    }
    clean
}

// Even a provider's "summary" can be a raw environment dump or part of a
// credential split across records. Classify redacted text locally and publish
// only host-owned descriptions, never substrings from the process.
fn progress_summary(text: &str, remaining: usize) -> Option<String> {
    let line = text.lines().map(str::trim).find(|s| !s.is_empty())?;
    if line.contains(['{', '}', '[', ']', '"', '=', '$', '%'])
        || line.contains("```")
        || line.contains("~~~")
    {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    let mentions = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let label = if mentions(&["测试", "验证", "test", "verif"]) {
        "CLI 正在分析验证结果\n"
    } else if mentions(&["差异", "变更", "diff", "review"]) {
        "CLI 正在复核变更\n"
    } else if mentions(&["搜索", "查找", "search", "locat"]) {
        "CLI 正在搜索项目\n"
    } else if mentions(&["检查", "文件", "inspect", "file", "read"]) {
        "CLI 正在检查目标文件\n"
    } else if mentions(&["计划", "规划", "plan"]) {
        "CLI 正在整理计划\n"
    } else {
        "CLI 正在分析\n"
    };
    (label.len() <= remaining).then(|| label.to_owned())
}

#[test]
fn progress_is_bounded_and_redacted_before_truncation() {
    let long = "正在检查".repeat(150);
    let hidden = clean(&format!("{long} token=private-marker"));
    assert!(progress_summary(&hidden, 8192).is_none());
    assert!(progress_summary(r#"{"tool":"read_file","arguments":"#, 8192).is_none());
    assert!(progress_summary(&long, 33).is_some_and(|s| s.len() <= 33 && s.ends_with('\n')));
    assert!(progress_summary(&long, 1).is_none());
    assert_eq!(
        progress_summary("检查 `src.rs`\nextra", 512).as_deref(),
        Some("CLI 正在检查目标文件\n")
    );
    for text in [
        "HOME=private-marker",
        "private-marker",
        "检查 private-marker",
        "private-marker\",",
    ] {
        assert!(!progress_summary(&clean(text), 512).is_some_and(|s| s.contains("private-marker")));
    }
}

// Never echo native tool identifiers, commands, paths, arguments or results.
// A reported command is not evidence that the workspace is unchanged.
fn activity(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "Read" | "read" | "read_file" | "read_many_files" => Some(("cli_read", "CLI 读取文件")),
        "Grep" | "Glob" | "Find" | "grep" | "glob" | "search_file_content" => {
            Some(("cli_search", "CLI 搜索项目"))
        }
        "LS" | "list_directory" => Some(("cli_list", "CLI 浏览目录")),
        "command_execution" => Some(("cli_command", "CLI 运行命令")),
        _ => None,
    }
}

fn charge(bytes: &mut usize, len: usize) -> io::Result<()> {
    *bytes = bytes.saturating_add(len);
    if *bytes > crate::byok::MAX_OUTPUT_BYTES {
        return Err(invalid());
    }
    Ok(())
}

#[test]
fn output_limit_includes_earlier_steps_and_diagnostics() {
    let mut bytes = crate::byok::MAX_OUTPUT_BYTES - 5;
    assert!(charge(&mut bytes, 3).is_ok());
    assert!(charge(&mut bytes, 2).is_ok());
    assert!(charge(&mut bytes, 1).is_err());
    assert!(charge(&mut bytes, usize::MAX).is_err());
}

impl<'a> Stream<'a> {
    pub(super) fn new(
        kind: CliEngineKind,
        usage: Usage,
        digest: [u8; 32],
        bytes: &'a mut usize,
    ) -> Self {
        let parser = CliStreamParser::new(match kind {
            CliEngineKind::Codex => Dialect::CodexJsonl,
            CliEngineKind::ClaudeCode => Dialect::ClaudeCodeStreamJson,
            CliEngineKind::Antigravity => Dialect::AntigravityJsonl,
            CliEngineKind::Custom => Dialect::PlainText,
        });
        Self {
            parser,
            kind,
            usage,
            digest,
            answer: String::new(),
            pending: String::new(),
            thinking: String::new(),
            progress_bytes: 0,
            answer_hidden: false,
            thinking_hidden: false,
            calls: VecDeque::new(),
            count: 0,
            bytes,
            complete: false,
            routed: None,
        }
    }

    /// Re-check the durable selection after waiting for a human decision.
    pub(super) fn still_selected(
        &self,
        db: &flint_storage::History,
        session: &str,
        check: &flint_core::CheckCommand,
    ) -> Result<bool, flint_storage::HistoryError> {
        let Some(chat) = crate::desktop::chat_number(session) else {
            return Ok(false);
        };
        let id = &self.usage.model;
        let selected = if let Some(route) = &self.routed {
            db.desktop_settings()?
                .routing
                .target(self.usage.role.clone())
                .1
                == Some(id.as_str())
                && !db.chat_uses_cli(chat)?
                && db.chat_uses_planner(chat)? == route.planner
                && (route.planner
                    || self.usage.role != flint_protocol::ModelRole::Executor
                    || db.chat_model(chat)?.is_none())
        } else {
            db.chat_cli_engine(chat)?.as_ref() == Some(id)
        };
        Ok(selected
            && db.cli_engine(id)?.is_some_and(|(profile, digest)| {
                profile.enabled
                    && profile.kind == self.kind
                    && digest == self.digest
                    && profile.args == check.args
                    && std::path::Path::new(&profile.program)
                        == dunce::simplified(std::path::Path::new(&check.program))
            }))
    }

    pub(super) fn display_stderr(&mut self, len: usize) -> io::Result<bool> {
        charge(self.bytes, len)?;
        Ok(self.routed.is_none())
    }

    pub(super) fn push(
        &mut self,
        channel: &mut Approval<'_, '_>,
        bytes: &[u8],
        deadline: Instant,
    ) -> io::Result<()> {
        charge(self.bytes, bytes.len())?;
        let events = self.parser.push_chunk(bytes);
        self.publish(channel, events, deadline)
    }

    pub(super) fn finish(
        &mut self,
        channel: &mut Approval<'_, '_>,
        deadline: Instant,
    ) -> io::Result<String> {
        let events = self.parser.finish();
        self.publish(channel, events, deadline)?;
        if self.kind != CliEngineKind::Custom && !self.complete {
            return Err(invalid());
        }
        self.flush(channel, true, true)?;
        self.flush(channel, false, true)?;
        if self.answer.trim().is_empty() {
            return Err(invalid());
        }
        Ok(std::mem::take(&mut self.answer))
    }

    // A failed process, decoder error or cancellation can skip finish().
    // Close display-only tool rows before closing their parent invocation.
    pub(super) fn close_tools(&mut self, channel: &mut Approval<'_, '_>) -> crate::Result<()> {
        for (_, id) in self.calls.drain(..) {
            channel
                .writer
                .record_tool_result(&id, false, "本地 CLI 未返回此操作的结果。")?;
        }
        Ok(())
    }

    // Join fragmented labels before redaction, including when a JSON delta
    // ends in the middle of a sensitive field. Never journal raw JSON.
    fn flush(
        &mut self,
        channel: &mut Approval<'_, '_>,
        thought: bool,
        final_part: bool,
    ) -> io::Result<()> {
        let pending = if thought {
            &mut self.thinking
        } else {
            &mut self.pending
        };
        if pending.len() > MAX_TEXT {
            return Err(invalid());
        }
        let end = if final_part {
            pending.len()
        } else {
            pending.rfind('\n').map_or(0, |i| i + 1)
        };
        if end == 0 {
            return Ok(());
        }
        let hidden = if thought {
            &mut self.thinking_hidden
        } else {
            &mut self.answer_hidden
        };
        let keys = self.routed.as_ref().map_or(&[][..], |r| r.keys.as_slice());
        let text = clean_chunk(&pending.drain(..end).collect::<String>(), keys, hidden);
        if !thought {
            self.answer.push_str(&text);
            if self.answer.len() > MAX_TEXT {
                return Err(invalid());
            }
        }
        if self.routed.is_some() {
            if !thought || self.usage.role == ModelRole::Summarizer {
                return Ok(());
            }
            let Some(text) = progress_summary(&text, 8192 - self.progress_bytes) else {
                return Ok(());
            };
            self.progress_bytes += text.len();
            return channel
                .publish(Payload::ThinkingDelta { text })
                .map_err(|_| invalid());
        }
        let mut tail = text.as_str();
        while !tail.is_empty() {
            let (part, rest) = tail.split_at(tail.floor_char_boundary(8192));
            channel
                .publish(if thought {
                    Payload::ThinkingDelta { text: part.into() }
                } else {
                    Payload::TextDelta { text: part.into() }
                })
                .map_err(|_| invalid())?;
            tail = rest;
        }
        Ok(())
    }

    fn start_tool(
        &self,
        channel: &mut Approval<'_, '_>,
        name: &str,
        detail: Option<String>,
    ) -> io::Result<Option<String>> {
        let (id, name, detail) = if let Some(route) = &self.routed {
            let Some((label, hint)) = activity(name) else {
                return Ok(None);
            };
            (
                format!("{}-step-{}", route.call, self.count),
                label.into(),
                Some(hint.into()),
            )
        } else {
            (format!("cli-step-{}", self.count), clean(name), detail)
        };
        channel
            .publish(Payload::ToolStarted {
                call_id: id.clone(),
                tool: name[..name.floor_char_boundary(120)].into(),
                detail,
            })
            .map_err(|_| invalid())?;
        Ok(Some(id))
    }

    fn publish(
        &mut self,
        channel: &mut Approval<'_, '_>,
        events: Vec<Event>,
        deadline: Instant,
    ) -> io::Result<()> {
        if self.routed.is_some() && self.parser.malformed {
            return Err(invalid());
        }
        for event in events {
            self.count += 1;
            if self.count > 4096
                || channel.cancellation.is_cancelled()
                || Instant::now() >= deadline
                || self.complete
            {
                return Err(invalid());
            }
            match event {
                Event::SessionStarted { .. } => (),
                Event::ThinkingDelta(text) => {
                    self.thinking.push_str(&text);
                    // Codex completed items and Claude assistant blocks are
                    // snapshots. Gemini may fragment a label over many rows.
                    let snapshot = self.routed.is_some() && self.kind != CliEngineKind::Antigravity;
                    self.flush(channel, true, snapshot)?;
                }
                Event::TextDelta(text) => {
                    if self.routed.is_some() && !self.thinking.is_empty() {
                        self.flush(channel, true, true)?;
                    }
                    if self.routed.is_some() && self.kind == CliEngineKind::Codex {
                        // Codex emits complete messages, including intermediate
                        // commentary. Only the last message can be a proposal.
                        self.answer.clear();
                        self.pending.clear();
                        self.answer_hidden = false;
                    }
                    self.pending.push_str(&text);
                    self.flush(channel, false, false)?;
                }
                Event::TurnCompleted { final_text } => {
                    self.flush(channel, true, true)?;
                    if let Some(text) = final_text {
                        if self.routed.is_some() {
                            // An explicit result supersedes any intermediate
                            // assistant messages, including proposed tools.
                            self.answer.clear();
                            self.pending.clear();
                            self.answer_hidden = false;
                            self.pending.push_str(&text);
                        } else if self.parser.accumulated_text().is_empty() {
                            self.pending.push_str(&text);
                        }
                    }
                    self.flush(channel, false, true)?;
                    self.complete = true;
                }
                Event::ToolStarted { .. } | Event::ToolCompleted { .. }
                    if self.routed.is_some() && self.usage.role == ModelRole::Summarizer => {}
                Event::ToolStarted {
                    call_id,
                    name,
                    summary,
                } => {
                    if self.routed.is_some() {
                        self.flush(channel, true, true)?;
                    }
                    let detail = self.routed.is_none().then(|| clean(&summary));
                    if let Some(id) = self.start_tool(channel, &name, detail)? {
                        self.calls.push_back((call_id, id));
                    }
                }
                Event::ToolCompleted {
                    call_id,
                    name,
                    summary,
                    success,
                } => {
                    let id = if let Some(index) =
                        self.calls.iter().position(|(key, _)| *key == call_id)
                    {
                        self.calls.remove(index).ok_or_else(invalid)?.1
                    } else {
                        let Some(id) = self.start_tool(channel, &name, None)? else {
                            continue;
                        };
                        id
                    };
                    let result = if self.routed.is_some() {
                        if success {
                            "CLI 报告操作完成"
                        } else {
                            "CLI 报告操作失败"
                        }
                        .to_owned()
                    } else {
                        clean(&summary)
                    };
                    channel
                        .writer
                        .record_tool_result(&id, success, &result)
                        .map_err(|_| invalid())?;
                    channel.notify.send_replace(None);
                }
                Event::UsageUpdated {
                    input_tokens,
                    output_tokens,
                    cached_input_tokens,
                } => {
                    let count = |n: u64| u32::try_from(n).map_err(|_| invalid());
                    let usage = &mut self.usage;
                    usage.cache_read_tokens = cached_input_tokens
                        .map(count)
                        .transpose()?
                        .or(usage.cache_read_tokens);
                    if let Some(n) = input_tokens {
                        let cached = if self.kind == CliEngineKind::ClaudeCode {
                            usage.cache_read_tokens.unwrap_or(0)
                        } else {
                            0
                        };
                        usage.input_tokens =
                            Some(count(n)?.checked_add(cached).ok_or_else(invalid)?);
                    }
                    usage.output_tokens = output_tokens
                        .map(count)
                        .transpose()?
                        .or(usage.output_tokens);
                    if self.routed.is_some() {
                        channel
                            .writer
                            .record_step_usage(usage)
                            .map_err(|_| invalid())?;
                    } else {
                        channel.writer.record_usage(usage).map_err(|_| invalid())?;
                    }
                    channel.notify.send_replace(None);
                }
                Event::Error(_) => return Err(invalid()),
            }
        }
        Ok(())
    }
}
