//! Provider-native tool transcripts. Only complete, validated rounds are dispatched.
use crate::{ByokError, PrefixEntry, PrefixFingerprint, ProviderFormat, StablePrefixInput};
use serde_json::{Value, json};
mod compaction;
pub use compaction::{ContextWatermark, stale_tool_summary};
mod structured;
use std::collections::{BTreeMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const MAX_BLOCKS: usize = 64;
const MAX_ROUND_BYTES: usize = 2 * 1024 * 1024;
const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024;
const MAX_EXPANSION_BYTES: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct ModelCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ToolRound {
    pub calls: Vec<ModelCall>,
    assistant: Value,
    format: ProviderFormat,
}

pub struct ToolConversation {
    format: ProviderFormat,
    definitions: BTreeMap<String, Value>,
    messages: Vec<Value>,
    bytes: usize,
    summaries: Vec<ResultSummary>,
    last_request: Option<compaction::RequestSize>,
    recent_edits: Vec<String>,
    warm_limit: usize,
    cold_limit: usize,
}

struct ResultSummary {
    message: usize,
    block: Option<usize>,
    replacement: String,
    requested: Arc<AtomicBool>,
    read_path: Option<String>,
}

fn invalid() -> ByokError {
    ByokError::InvalidField("tool transcript".into())
}

impl ToolConversation {
    pub(crate) fn supports(&self, format: ProviderFormat) -> bool {
        self.format == format
    }

    pub fn new(format: ProviderFormat) -> Self {
        Self::with_input_capacity(format, 128 * 1024)
    }

    pub fn with_input_capacity(format: ProviderFormat, capacity: usize) -> Self {
        let capacity = capacity.min(MAX_EXPANSION_BYTES);
        Self {
            format,
            definitions: BTreeMap::new(),
            messages: Vec::new(),
            summaries: Vec::new(),
            last_request: None,
            recent_edits: Vec::new(),
            bytes: 0,
            warm_limit: capacity.max(64 * 1024),
            cold_limit: capacity / 2,
        }
    }

    /// One batch may use the warm window even before cache reuse is known.
    pub fn expansion_limit(&self) -> usize {
        self.warm_limit
    }

    pub(crate) fn is_defined(&self, name: &str) -> bool {
        self.definitions.contains_key(name)
    }

    pub(crate) fn undefine(&mut self, name: &str) {
        self.definitions.remove(name);
    }

    pub fn define(&mut self, name: &str, description: &str, parameters: Value) {
        let mut definition = match self.format {
            // Responses must retain the optional fields of native tools.
            ProviderFormat::OpenAiResponses => {
                json!({"type":"function","name":name,"description":description,"parameters":parameters,"strict":false})
            }
            ProviderFormat::Gemini => {
                json!({"name":name,"description":description,"parametersJsonSchema":parameters})
            }
            ProviderFormat::OpenAiCompatible => {
                json!({"type":"function", "function":{"name":name,"description":description,"parameters":parameters}})
            }
            ProviderFormat::Anthropic => {
                json!({"name":name,"description":description,"input_schema":parameters})
            }
        };
        definition.sort_all_objects();
        self.definitions.insert(name.to_owned(), definition);
    }

    pub(crate) fn prefix(
        &self,
        system: Option<&str>,
        rules: &[PrefixEntry],
    ) -> Result<PrefixFingerprint, ByokError> {
        let mut prompt = system;
        for (i, entry) in rules.iter().enumerate() {
            let text = std::str::from_utf8(&entry.content).map_err(|_| invalid())?;
            let rest = prompt.ok_or_else(invalid)?;
            let rest = if i == 0 {
                rest
            } else {
                rest.strip_prefix("\n\n").ok_or_else(invalid)?
            };
            prompt = Some(rest.strip_prefix(text).ok_or_else(invalid)?);
        }
        let prompt = prompt.filter(|s| !s.is_empty());
        let tools = self
            .definitions
            .iter()
            .map(|(name, definition)| {
                let bytes = serde_json::to_vec(definition).map_err(|_| invalid())?;
                Ok(PrefixEntry::new(name, bytes))
            })
            .collect::<Result<_, ByokError>>()?;
        PrefixFingerprint::calculate(&StablePrefixInput {
            system_prompt: prompt.map(|s| s.as_bytes().to_vec()),
            rules: rules.to_vec(),
            tools,
        })
        .map_err(|_| invalid())
    }

    pub fn append(
        &mut self,
        round: ToolRound,
        results: Vec<(bool, String)>,
    ) -> Result<(), ByokError> {
        if round.format != self.format || results.len() != round.calls.len() {
            return Err(invalid());
        }
        let mut messages = match (self.format, round.assistant) {
            (ProviderFormat::OpenAiResponses, Value::Array(items)) => items,
            (ProviderFormat::OpenAiResponses, _) => return Err(invalid()),
            (_, item) => vec![item],
        };
        let result_bytes = results.iter().map(|(_, text)| text.len()).sum::<usize>();
        let pairs = round.calls.into_iter().zip(results);
        match self.format {
            ProviderFormat::OpenAiResponses => messages.extend(pairs.map(|(call,(ok,output))|{
                json!({"type":"function_call_output","call_id":call.id,"output":if ok {output} else {format!("Error: {output}")}})
            })),
            ProviderFormat::Gemini => {
                let request = messages[0]["parts"].as_array().ok_or_else(invalid)?;
                let mut ids = request.iter().filter_map(|part|part.get("functionCall"));
                let mut parts=Vec::new();
                for (call,(ok,output)) in pairs {
                    let original=ids.next().ok_or_else(invalid)?;
                    let key=if ok {"output"} else {"error"};
                    let mut reply=json!({"name":call.name,"response":{(key):output}});
                    if let Some(id)=original.get("id") {
                        reply["id"]=id.clone();
                    }
                    parts.push(json!({"functionResponse":reply}));
                }
                messages.push(json!({"role":"user","parts":parts}));
            }
            ProviderFormat::OpenAiCompatible => messages.extend(pairs.map(|(call, (ok, output))| {
                json!({"role":"tool","tool_call_id":call.id,"content": if ok { output } else { format!("Error: {output}") }})
            })),
            ProviderFormat::Anthropic => {
                let content = pairs.map(|(call, (ok, output))| json!({"type":"tool_result","tool_use_id":call.id,"is_error":!ok,"content":output})).collect::<Vec<_>>();
                messages.push(json!({"role":"user","content":content}));
            }
        }
        self.extend(messages)?;
        if let Some(last) = &mut self.last_request {
            last.result_bytes = last.result_bytes.saturating_add(result_bytes);
        }
        Ok(())
    }

    /// Continue the same assignment without replacing the original user message
    /// or separating a provider tool call from its result.
    pub fn append_revision(
        &mut self,
        summary: String,
        correction: String,
    ) -> Result<(), ByokError> {
        // A large patch can live in the assistant's tool arguments even after
        // every result was trimmed. Restart from the original scoped brief and
        // the review pair instead of replaying oversized patches on each retry.
        self.compact(self.warm_limit)?;
        if self.bytes > self.warm_limit && !self.recent_edits.is_empty() {
            // Prefer references to edited files over discarding every turn.
            let edits = std::mem::take(&mut self.recent_edits);
            let result = self.compact(self.warm_limit);
            self.recent_edits = edits;
            result?;
        }
        if self.bytes > self.warm_limit {
            self.messages.clear();
            self.summaries.clear();
            self.last_request = None;
            self.bytes = 0;
        }
        if self.format == ProviderFormat::Gemini {
            return self.extend(vec![
                json!({"role":"model","parts":[{"text":summary}]}),
                json!({"role":"user","parts":[{"text":correction}]}),
            ]);
        }
        self.extend(vec![
            json!({"role":"assistant", "content":summary}),
            json!({"role":"user", "content":correction}),
        ])
    }

    fn extend(&mut self, messages: Vec<Value>) -> Result<(), ByokError> {
        let mut bytes = self.bytes;
        for message in &messages {
            bytes = bytes.saturating_add(serde_json::to_vec(message).map_err(|_| invalid())?.len());
        }
        if bytes > MAX_TRANSCRIPT_BYTES {
            return Err(invalid());
        }
        self.bytes = bytes;
        self.messages.extend(messages);
        Ok(())
    }

    /// Attach a summary to a result of the most recently appended round. Use its
    /// position, since model-generated call IDs can repeat across rounds.
    pub fn remember_summary(
        &mut self,
        from_end: usize,
        text: String,
        requested: Arc<AtomicBool>,
    ) -> Result<(), ByokError> {
        self.remember_tool_summary(from_end, text, requested, None)
    }

    /// Supply a path only for successful file reads. A file's contents can
    /// themselves begin with the provider's failure marker.
    pub fn remember_tool_summary(
        &mut self,
        from_end: usize,
        text: String,
        requested: Arc<AtomicBool>,
        read_path: Option<&str>,
    ) -> Result<(), ByokError> {
        let offset = from_end.checked_add(1).ok_or_else(invalid)?;
        let (message, block) = match self.format {
            ProviderFormat::OpenAiCompatible | ProviderFormat::OpenAiResponses => {
                let index = self
                    .messages
                    .len()
                    .checked_sub(offset)
                    .ok_or_else(invalid)?;
                if self.messages[index]["role"] != "tool"
                    && self.messages[index]["type"] != "function_call_output"
                {
                    return Err(invalid());
                }
                (index, None)
            }
            ProviderFormat::Anthropic | ProviderFormat::Gemini => {
                let index = self.messages.len().checked_sub(1).ok_or_else(invalid)?;
                let key = if self.format == ProviderFormat::Gemini {
                    "parts"
                } else {
                    "content"
                };
                let blocks = self.messages[index][key].as_array().ok_or_else(invalid)?;
                let block = blocks.len().checked_sub(offset).ok_or_else(invalid)?;
                if blocks[block]["type"] != "tool_result"
                    && !blocks[block]["functionResponse"].is_object()
                {
                    return Err(invalid());
                }
                (index, Some(block))
            }
        };
        let key = if self.format == ProviderFormat::OpenAiResponses {
            "output"
        } else {
            "content"
        };
        let replacement = if read_path.is_none()
            && block.is_none()
            && self.messages[message][key]
                .as_str()
                .is_some_and(|t| t.starts_with("Error: "))
        {
            format!("Error: {text}")
        } else {
            text
        };
        self.summaries.push(ResultSummary {
            message,
            block,
            replacement,
            requested,
            read_path: read_path.map(compaction::path_key),
        });
        Ok(())
    }

    pub fn compact_requested(&mut self) -> Result<(), ByokError> {
        self.compact(usize::MAX)
    }

    /// Only previously sent results qualify. Keep the newest tool batch intact
    /// until the executor has had one chance to consume it.
    pub fn prepare_replay(
        &mut self,
        cache_read: Option<u32>,
        input: Option<u32>,
    ) -> Result<(), ByokError> {
        let warm = matches!((cache_read, input), (Some(read), Some(total))
            if total > 0 && read >= total.div_ceil(2));
        self.compact(if warm {
            self.warm_limit
        } else {
            self.cold_limit
        })
    }

    fn compact(&mut self, limit: usize) -> Result<(), ByokError> {
        self.compact_before(limit, self.messages.len())
    }

    fn compact_before(&mut self, limit: usize, sent: usize) -> Result<(), ByokError> {
        // Keep one most recent read per recently changed file. Older copies
        // of the same file can still be reclaimed. Manual trim takes priority.
        let protected: Vec<_> = self
            .recent_edits
            .iter()
            .filter_map(|path| {
                self.summaries
                    .iter()
                    .rev()
                    .find(|s| s.read_path.as_ref() == Some(path))
                    .map(|s| (s.message, s.block))
            })
            .collect();
        // Tickets are registered in call order. Replace only as many old
        // results as needed, leaving recent reads and call/result pairs intact.
        let mut index = 0;
        while index < self.summaries.len() {
            let entry = &self.summaries[index];
            let requested = entry.requested.load(Ordering::Acquire);
            if (self.bytes <= limit
                || entry.message >= sent
                || protected.contains(&(entry.message, entry.block)))
                && !requested
            {
                index += 1;
                continue;
            }
            let entry = self.summaries.remove(index);
            let message = &mut self.messages[entry.message];
            let value = match (self.format, entry.block) {
                (ProviderFormat::Gemini, Some(i)) => {
                    let reply = &mut message["parts"][i]["functionResponse"]["response"];
                    let key = if reply.get("error").is_some() {
                        "error"
                    } else {
                        "output"
                    };
                    &mut reply[key]
                }
                (ProviderFormat::OpenAiResponses, None) => &mut message["output"],
                (ProviderFormat::Anthropic, Some(i)) => &mut message["content"][i]["content"],
                (ProviderFormat::OpenAiCompatible, None) => &mut message["content"],
                _ => return Err(invalid()),
            };
            let old = serde_json::to_vec(value).map_err(|_| invalid())?.len();
            let new = serde_json::to_vec(&entry.replacement)
                .map_err(|_| invalid())?
                .len();
            // Escapes can make a shorter excerpt larger on the wire. Keep
            // the cached prefix intact when an automatic trim saves nothing.
            if !requested && new >= old {
                continue;
            }
            *value = Value::String(entry.replacement);
            self.bytes = self.bytes - old + new;
        }
        if self.bytes > MAX_TRANSCRIPT_BYTES {
            return Err(invalid());
        }
        Ok(())
    }

    /// Local engines use the same transcript and tool definitions as a
    /// chat-compatible provider, without an HTTP envelope or credentials.
    pub fn local_context(&self, mut messages: Vec<Value>) -> Result<Value, ByokError> {
        if self.format != ProviderFormat::OpenAiCompatible {
            return Err(invalid());
        }
        messages.extend(self.messages.iter().cloned());
        Ok(
            json!({"messages":messages, "tools":self.definitions.values().map(|tool| &tool["function"]).collect::<Vec<_>>() }),
        )
    }

    /// Only an explicitly offered tool may enter the host dispatch loop.
    /// Assign the call ID locally, irrespective of any CLI-native events.
    pub fn local_call(&self, id: &str, name: &str, args: Value) -> Result<ToolRound, ByokError> {
        if self.format != ProviderFormat::OpenAiCompatible
            || !self.definitions.contains_key(name)
            || !args.is_object()
        {
            return Err(invalid());
        }
        let mut fragments = Fragments::default();
        fragments.openai(&json!({"tool_calls":[{"index":0,"id":id,
            "function":{"name":name,"arguments":args.to_string()}}]}))?;
        fragments
            .finish(self.format, Some("tool_calls"))?
            .ok_or_else(invalid)
    }

    pub(crate) fn apply(&self, payload: &mut Value) -> Result<(), ByokError> {
        let key = match self.format {
            ProviderFormat::OpenAiResponses => "input",
            ProviderFormat::Gemini => "contents",
            _ => "messages",
        };
        let messages = payload[key].as_array_mut().ok_or_else(invalid)?;
        messages.extend(self.messages.iter().cloned());
        if !self.definitions.is_empty() {
            let tools = Value::Array(self.definitions.values().cloned().collect());
            payload["tools"] = if self.format == ProviderFormat::Gemini {
                json!([{"functionDeclarations":tools}])
            } else {
                tools
            };
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Fragments {
    responses: BTreeMap<u64, structured::Item>,
    gemini: Vec<Value>,
    bytes: usize,
    text: String,
    reasoning: String,
    openai: BTreeMap<u64, OpenAiCall>,
    anthropic: BTreeMap<u64, AnthropicBlock>,
}

#[derive(Default)]
struct OpenAiCall {
    id: String,
    name: String,
    args: String,
}

struct AnthropicBlock {
    body: Value,
    args: String,
    closed: bool,
}

fn reserve(bytes: &mut usize, amount: usize) -> Result<(), ByokError> {
    *bytes = bytes.saturating_add(amount);
    if *bytes > MAX_ROUND_BYTES {
        return Err(invalid());
    }
    Ok(())
}

fn append_text(
    bytes: &mut usize,
    target: &mut String,
    text: Option<&str>,
) -> Result<(), ByokError> {
    if let Some(text) = text {
        reserve(bytes, text.len())?;
        target.push_str(text);
    }
    Ok(())
}

fn index(value: &Value) -> Result<u64, ByokError> {
    value["index"]
        .as_u64()
        .filter(|n| *n < MAX_BLOCKS as u64)
        .ok_or_else(invalid)
}

fn arguments(raw: &str) -> Result<Value, ByokError> {
    let value: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    if !value.is_object() {
        return Err(invalid());
    }
    Ok(value)
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, ByokError> {
    value[key].as_str().ok_or_else(invalid)
}

impl Fragments {
    pub(crate) fn has_tool_calls(&self) -> bool {
        !self.openai.is_empty()
            || self
                .anthropic
                .values()
                .any(|slot| slot.body["type"] == "tool_use")
            || self.has_structured_tool_calls()
    }

    pub(crate) fn openai(&mut self, delta: &Value) -> Result<(), ByokError> {
        append_text(&mut self.bytes, &mut self.text, delta["content"].as_str())?;
        append_text(
            &mut self.bytes,
            &mut self.reasoning,
            delta["reasoning_content"].as_str(),
        )?;
        if let Some(calls) = delta.get("tool_calls") {
            let calls = calls
                .as_array()
                .filter(|calls| calls.len() <= MAX_BLOCKS)
                .ok_or_else(invalid)?;
            for call in calls {
                if let Some(kind) = call.get("type").and_then(Value::as_str)
                    && !kind.is_empty()
                    && kind != "function"
                {
                    return Err(invalid());
                }
                let slot = self.openai.entry(index(call)?).or_default();
                append_text(&mut self.bytes, &mut slot.id, call["id"].as_str())?;
                append_text(
                    &mut self.bytes,
                    &mut slot.name,
                    call["function"]["name"].as_str(),
                )?;
                append_text(
                    &mut self.bytes,
                    &mut slot.args,
                    call["function"]["arguments"].as_str(),
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn anthropic(&mut self, kind: &str, value: &Value) -> Result<(), ByokError> {
        match kind {
            "content_block_start" => {
                let body = &value["content_block"];
                reserve(
                    &mut self.bytes,
                    serde_json::to_vec(body).map_err(|_| invalid())?.len(),
                )?;
                if self
                    .anthropic
                    .insert(
                        index(value)?,
                        AnthropicBlock {
                            body: body.clone(),
                            args: String::new(),
                            closed: false,
                        },
                    )
                    .is_some()
                {
                    return Err(invalid());
                }
            }
            "content_block_delta" => {
                // Some compatible gateways emit display-only deltas without block
                // framing. Such deltas cannot create or modify any tool call.
                let Some(slot) = value["index"]
                    .as_u64()
                    .and_then(|i| self.anthropic.get_mut(&i))
                else {
                    return if value["delta"]["type"] == "input_json_delta" {
                        Err(invalid())
                    } else {
                        Ok(())
                    };
                };
                let delta = &value["delta"];
                if slot.closed {
                    return Err(invalid());
                }
                let kind = field(&slot.body, "type")?;
                let (key, text) = match (kind, field(delta, "type")?) {
                    ("tool_use", "input_json_delta") => {
                        append_text(
                            &mut self.bytes,
                            &mut slot.args,
                            Some(field(delta, "partial_json")?),
                        )?;
                        return Ok(());
                    }
                    ("text", "text_delta") => ("text", field(delta, "text")?),
                    ("thinking", "thinking_delta") => ("thinking", field(delta, "thinking")?),
                    ("thinking", "signature_delta") => ("signature", field(delta, "signature")?),
                    _ => return Ok(()),
                };
                let mut joined = slot.body[key].as_str().unwrap_or_default().to_owned();
                append_text(&mut self.bytes, &mut joined, Some(text))?;
                slot.body[key] = Value::String(joined);
            }
            "content_block_stop" => {
                if let Some(slot) = value["index"]
                    .as_u64()
                    .and_then(|i| self.anthropic.get_mut(&i))
                {
                    if slot.closed {
                        return Err(invalid());
                    }
                    slot.closed = true;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn finish(
        &mut self,
        format: ProviderFormat,
        reason: Option<&str>,
    ) -> Result<Option<ToolRound>, ByokError> {
        let mut calls = Vec::new();
        let assistant = match format {
            ProviderFormat::OpenAiResponses => {
                let Some(items) = self.finish_responses(&mut calls)? else {
                    return Ok(None);
                };
                items
            }
            ProviderFormat::Gemini => {
                let Some(parts) = self.finish_gemini(&mut calls)? else {
                    return Ok(None);
                };
                parts
            }
            ProviderFormat::OpenAiCompatible => {
                if self.openai.is_empty() && reason != Some("tool_calls") {
                    return Ok(None);
                }
                if self.openai.is_empty()
                    || !matches!(
                        reason,
                        None | Some("tool_calls" | "stop" | "function_call" | "STOP" | "end_turn")
                    )
                {
                    return Err(ByokError::Incomplete);
                }
                let mut entries = Vec::new();
                for (_, call) in std::mem::take(&mut self.openai) {
                    calls.push(ModelCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: arguments(&call.args)?,
                    });
                    entries.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.args}}));
                }
                let text = (!self.text.is_empty()).then_some(&self.text);
                let mut message = json!({"role":"assistant","content":text,"tool_calls":entries});
                if !self.reasoning.is_empty() {
                    message["reasoning_content"] = json!(self.reasoning);
                }
                message
            }
            ProviderFormat::Anthropic => {
                let has_calls = self
                    .anthropic
                    .values()
                    .any(|slot| slot.body["type"] == "tool_use");
                if !has_calls && reason != Some("tool_use") {
                    return Ok(None);
                }
                if !has_calls
                    || !matches!(
                        reason,
                        None | Some("tool_use" | "end_turn" | "stop_sequence")
                    )
                {
                    return Err(ByokError::Incomplete);
                }
                let mut content = Vec::new();
                for (_, mut slot) in std::mem::take(&mut self.anthropic) {
                    if !slot.closed {
                        return Err(ByokError::Incomplete);
                    }
                    if slot.body["type"] == "tool_use" {
                        if !slot.args.is_empty() {
                            slot.body["input"] = arguments(&slot.args)?;
                        }
                        if !slot.body["input"].is_object() {
                            return Err(invalid());
                        }
                        calls.push(ModelCall {
                            id: field(&slot.body, "id")?.to_owned(),
                            name: field(&slot.body, "name")?.to_owned(),
                            arguments: slot.body["input"].clone(),
                        });
                    }
                    content.push(slot.body);
                }
                json!({"role":"assistant","content":content})
            }
        };
        let mut ids = HashSet::new();
        if calls.is_empty()
            || calls.iter().any(|call| {
                call.id.is_empty()
                    || call.id.len() > 256
                    || call.id.chars().any(char::is_control)
                    || call.name.is_empty()
                    || call.name.len() > 128
                    || !ids.insert(&call.id)
            })
        {
            return Err(invalid());
        }
        Ok(Some(ToolRound {
            calls,
            assistant,
            format,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(tools: &mut ToolConversation, text: String) -> Result<Arc<AtomicBool>, ByokError> {
        let round = ToolRound {
            format: tools.format,
            assistant: json!({"role":"assistant","content":"read"}),
            calls: vec![ModelCall {
                id: "same-id".into(),
                name: "read_file".into(),
                arguments: json!({}),
            }],
        };
        tools.append(round, vec![(true, text)])?;
        let ticket = Arc::new(AtomicBool::new(false));
        tools.remember_summary(0, "reference".into(), Arc::clone(&ticket))?;
        Ok(ticket)
    }

    #[test]
    fn long_replay_trims_oldest_first_and_honors_manual_trim() -> Result<(), ByokError> {
        for format in [ProviderFormat::OpenAiCompatible, ProviderFormat::Anthropic] {
            let mut tools = ToolConversation::with_input_capacity(format, 983_616);
            let first = read(&mut tools, "a".repeat(300_000))?;
            let second = read(&mut tools, "b".repeat(300_000))?;
            tools.prepare_replay(Some(50), Some(100))?;
            tools.append_revision("done".into(), "check again".into())?;
            assert!(tools.bytes > 600_000);
            assert_eq!(Arc::strong_count(&first), 2);
            tools.prepare_replay(Some(49), Some(100))?;
            assert_eq!(Arc::strong_count(&first), 1);
            assert!(tools.bytes > 300_000 && tools.bytes < 301_000);
            tools.prepare_replay(None, None)?;
            assert_eq!(Arc::strong_count(&second), 2);
            second.store(true, Ordering::Release);
            let third = read(&mut tools, "c".repeat(96 * 1024))?;
            tools.compact_requested()?;
            assert_eq!(Arc::strong_count(&second), 1);
            assert_eq!(Arc::strong_count(&third), 2);
            assert!(tools.bytes > 96 * 1024 && tools.bytes < 98 * 1024);
        }
        Ok(())
    }

    #[test]
    fn extreme_capacity_never_bypasses_transcript_limit() {
        let mut tools =
            ToolConversation::with_input_capacity(ProviderFormat::OpenAiCompatible, usize::MAX);
        assert_eq!(tools.expansion_limit(), 1024 * 1024);
        assert!(
            tools
                .extend(vec![Value::String("x".repeat(MAX_TRANSCRIPT_BYTES))])
                .is_err()
        );
        assert_eq!(tools.bytes, 0);
        assert!(tools.messages.is_empty());
    }
}
