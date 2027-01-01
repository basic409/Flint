//! Translate untrusted stdout into display-only events. The host owns call
//! IDs, approval, usage identity, budget, cancellation and final task state.
use super::{
    harness::Approval,
    parsers::{CliStreamDialect as Dialect, CliStreamEvent as Event, CliStreamParser},
};
use flint_protocol::{CliEngineKind, Payload, Usage};
use std::{collections::VecDeque, io};

const MAX_TEXT: usize = flint_cli_host::ask::MAX_ANSWER;

pub(super) struct Routed {
    pub call: String,
    pub planner: bool,
    pub keys: Vec<flint_core::ApiKey>,
}

pub(super) struct Stream {
    parser: CliStreamParser,
    kind: CliEngineKind,
    pub(super) usage: Usage,
    digest: [u8; 32],
    answer: String,
    pending: String,
    thinking: String,
    answer_hidden: bool,
    thinking_hidden: bool,
    calls: VecDeque<(Option<String>, String)>,
    count: usize,
    bytes: usize,
    complete: bool,
    // Routed stdout is private to the host until a whole reply has been
    // validated. Native CLI tool events never authorize Flint operations.
    pub(super) routed: Option<Routed>,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn clean(text: &str) -> String {
    clean_chunk(text, &mut false)
}

fn clean_chunk(text: &str, hidden: &mut bool) -> String {
    // Advance multiline redaction even if a control character forces the
    // display to suppress the entire chunk.
    let clean =
        crate::desktop::redact_chunk(&text.replace("\r\n", "\n").replace('\r', ""), &[], hidden);
    if text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
            || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) {
        return "[输出行已隐藏]".into();
    }
    clean
}

impl Stream {
    pub(super) fn new(kind: CliEngineKind, usage: Usage, digest: [u8; 32]) -> Self {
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
            answer_hidden: false,
            thinking_hidden: false,
            calls: VecDeque::new(),
            count: 0,
            bytes: 0,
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

    pub(super) fn push(&mut self, channel: &mut Approval<'_, '_>, bytes: &[u8]) -> io::Result<()> {
        self.bytes += bytes.len();
        if self.bytes > 8 * 1024 * 1024 {
            return Err(invalid());
        }
        let events = self.parser.push_chunk(bytes);
        self.publish(channel, events)
    }

    pub(super) fn finish(&mut self, channel: &mut Approval<'_, '_>) -> io::Result<String> {
        let events = self.parser.finish();
        self.publish(channel, events)?;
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
        let text = clean_chunk(&pending.drain(..end).collect::<String>(), hidden);
        if !thought {
            self.answer.push_str(&text);
            if self.answer.len() > MAX_TEXT {
                return Err(invalid());
            }
        }
        if self.routed.is_some() {
            return Ok(());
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
    ) -> io::Result<String> {
        let id = format!("cli-step-{}", self.count);
        let name = clean(name);
        channel
            .publish(Payload::ToolStarted {
                call_id: id.clone(),
                tool: name[..name.floor_char_boundary(120)].into(),
                detail,
            })
            .map_err(|_| invalid())?;
        Ok(id)
    }

    fn publish(&mut self, channel: &mut Approval<'_, '_>, events: Vec<Event>) -> io::Result<()> {
        if self.routed.is_some() && self.parser.malformed {
            return Err(invalid());
        }
        for event in events {
            self.count += 1;
            if self.count > 4096 || channel.cancellation.is_cancelled() || self.complete {
                return Err(invalid());
            }
            match event {
                Event::SessionStarted { .. } => (),
                Event::ThinkingDelta(text) => {
                    self.thinking.push_str(&text);
                    self.flush(channel, true, false)?;
                }
                Event::TextDelta(text) => {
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
                    if self.routed.is_some() => {}
                Event::ToolStarted {
                    call_id,
                    name,
                    summary,
                } => {
                    let id = self.start_tool(channel, &name, Some(clean(&summary)))?;
                    self.calls.push_back((call_id, id));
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
                        self.start_tool(channel, &name, None)?
                    };
                    channel
                        .writer
                        .record_tool_result(&id, success, &clean(&summary))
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
