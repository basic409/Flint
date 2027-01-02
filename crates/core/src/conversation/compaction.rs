//! Local replay policy. Only replace tool result strings on the next request.
use super::{ModelCall, ToolConversation};
use crate::ByokError;
use flint_protocol::{BudgetConfig, CompressionConfig, Usage};
use std::fmt::Write;

const DEFAULT_WINDOW: u32 = 128 * 1024;
const BYTES_PER_TOKEN: usize = 3;
const RECENT_FILES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextWatermark {
    pub window_tokens: usize,
    pub used_tokens: usize,
    pub threshold_tokens: usize,
}

impl ContextWatermark {
    pub fn reached(&self) -> bool {
        self.used_tokens >= self.threshold_tokens
    }
}

pub(super) struct RequestSize {
    sent: usize,
    bytes: usize,
    input: usize,
    output: usize,
    window: Option<u32>,
    warm: bool,
}

pub(super) fn path_key(path: &str) -> String {
    let key = path.replace('\\', "/").trim_start_matches("./").to_owned();
    if cfg!(windows) {
        key.to_ascii_lowercase()
    } else {
        key
    }
}

impl ToolConversation {
    /// Only successful edits affect priority. Bounded across long tool loops.
    pub fn note_edit(&mut self, path: &str) {
        let key = path_key(path);
        if !key.is_empty() {
            self.recent_edits.retain(|p| p != &key);
            self.recent_edits.insert(0, key);
            self.recent_edits.truncate(RECENT_FILES);
        }
    }

    /// Call before appending the reply. This boundary belongs to one
    /// transcript, so a planner cannot reclaim an executor's unseen batch.
    pub fn observe_request(&mut self, usage: Option<&Usage>, window: Option<u32>, bytes: usize) {
        let input = usage.and_then(|u| u.context_used.or(u.input_tokens));
        self.last_request = Some(RequestSize {
            sent: self.messages.len(),
            bytes: self.bytes,
            input: input.map_or_else(|| bytes.div_ceil(BYTES_PER_TOKEN), |n| n as usize),
            output: usage.and_then(|u| u.output_tokens).unwrap_or(0) as usize,
            window: usage
                .and_then(|u| u.context_limit)
                .or(window)
                .filter(|n| *n > 0),
            warm: matches!((usage.and_then(|u| u.cache_read_tokens), input),
                (Some(read), Some(total)) if total > 0 && read >= total.div_ceil(2)),
        });
    }

    pub fn prepare_context(
        &mut self,
        compression: CompressionConfig,
        budget: BudgetConfig,
    ) -> Result<Option<ContextWatermark>, ByokError> {
        let Some(last) = self.last_request.take() else {
            self.compact_requested()?;
            return Ok(None);
        };
        let window_tokens = last.window.unwrap_or(DEFAULT_WINDOW) as usize;
        let explicit = compression.threshold(window_tokens);
        let threshold_tokens = explicit.unwrap_or_else(|| {
            (window_tokens as u64 * u64::from(budget.context_warn_percent)).div_ceil(100) as usize
        });
        // Growth includes the assistant tool calls. Don't count them a second
        // time when the provider also reports output tokens.
        let growth = self
            .bytes
            .saturating_sub(last.bytes)
            .div_ceil(BYTES_PER_TOKEN);
        let watermark = ContextWatermark {
            window_tokens,
            used_tokens: last.input.saturating_add(growth.max(last.output)),
            threshold_tokens,
        };
        let mut limit = usize::MAX;
        if compression.auto_enabled && compression.is_valid() && threshold_tokens > 0 {
            if watermark.reached() {
                let excess = watermark.used_tokens - threshold_tokens + 1;
                limit = self
                    .bytes
                    .saturating_sub(excess.saturating_mul(BYTES_PER_TOKEN));
            }
            // Retain the byte-based cache fallback for unadvertised windows.
            if explicit.is_none() && last.window.is_none() {
                let cap = if last.warm {
                    self.warm_limit
                } else {
                    self.cold_limit
                };
                limit = limit.min(cap.saturating_add(self.bytes.saturating_sub(last.bytes)));
            }
        }
        self.compact_before(limit, last.sent)?;
        Ok(Some(watermark))
    }
}

fn prefix(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes.min(text.len()))]
}

fn numbered(line: &str) -> Option<u64> {
    line.split_once(':')?.0.trim().parse().ok()
}

/// A bounded digest from the original tool text, before head/tail clipping
/// can hide diagnostics. Only select location metadata and short excerpts.
pub fn stale_tool_summary(call: &ModelCall, text: &str) -> Option<String> {
    if text.len() < 2048 {
        return None;
    }
    let path = |field: &str| prefix(call.arguments[field].as_str().unwrap_or_default(), 256);
    let mut digest = match call.name.as_str() {
        "read_lines" => {
            let mut numbers = text.lines().filter_map(numbered);
            let first = numbers.next()?;
            let last = numbers.next_back().unwrap_or(first);
            format!("[read_lines {} lines {first}-{last}]", path("path"))
        }
        "read_file" => {
            let offset = call.arguments["offset"].as_u64().unwrap_or(0);
            let end = offset.saturating_add(text.len() as u64);
            let lines = if offset == 0 {
                format!(" lines 1-{}", text.lines().count())
            } else {
                String::new()
            };
            format!("[read_file {} bytes {offset}..{end}{lines}]", path("path"))
        }
        "grep" => format!("[grep root={}]", path("root")),
        "run_workspace_command" | "windows_shell" | "git_read" => {
            format!("[{}]", call.name)
        }
        _ => return None,
    };

    if call.name == "grep" {
        // Prefer references from distinct files over repeated hits in one file.
        let mut paths = Vec::new();
        for line in text.lines() {
            if let Some((file, rest)) = line.split_once(':')
                && numbered(rest).is_some()
                && !paths.contains(&file)
            {
                paths.push(file);
                let _ = write!(digest, "\n{}", prefix(line, 160));
                if paths.len() == 4 {
                    break;
                }
            }
        }
    } else if matches!(
        call.name.as_str(),
        "run_workspace_command" | "windows_shell" | "git_read"
    ) {
        let mut lines = text.lines();
        if let Some(status) = lines.next().filter(|line| line.starts_with("exit_code=")) {
            let _ = write!(digest, "\n{}", prefix(status, 100));
        }
        // Prefer explicit failures over progress chatter on stderr. Keep a
        // compiler's following source location even if it has no error label.
        let mut diagnostics = text
            .lines()
            .map(str::trim)
            .filter(|line| {
                let lower = prefix(line, 240).to_ascii_lowercase();
                lower.starts_with("-->")
                    || ["error", "failed", "panic", "fatal"]
                        .iter()
                        .any(|word| lower.contains(word))
            })
            .peekable();
        if diagnostics.peek().is_some() {
            for line in diagnostics.take(4) {
                let _ = write!(digest, "\n{}", prefix(line, 180));
            }
        } else if let Some((_, stderr)) = text.rsplit_once("\nstderr:\n")
            && !stderr.trim().is_empty()
        {
            let _ = write!(digest, "\n{}", prefix(stderr.trim(), 360));
        } else if let Some((_, stdout)) = text.split_once("\nstdout:\n") {
            let _ = write!(digest, "\n{}", prefix(stdout, 320));
        }
    }
    if !digest.contains('\n') {
        digest.push('\n');
        digest.push_str(prefix(text, 320));
    }
    Some(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderFormat;
    use serde_json::json;
    use std::sync::{Arc, atomic::AtomicBool};

    fn read(tools: &mut ToolConversation, path: &str) -> Result<(), ByokError> {
        tools.define("read_file", "read", json!({}));
        let round = tools.local_call("same", "read_file", json!({"path": path}))?;
        let text = format!("{}END-{path}", "界".repeat(1000));
        let digest =
            stale_tool_summary(&round.calls[0], &text).ok_or_else(super::super::invalid)?;
        tools.append(round, vec![(true, text)])?;
        tools.remember_tool_summary(0, digest, Arc::new(AtomicBool::new(false)), Some(path))
    }

    fn measured(tokens: u32) -> Usage {
        Usage {
            request_id: "r".into(),
            provider: "local".into(),
            model: "m".into(),
            role: flint_protocol::ModelRole::Executor,
            confidence: flint_protocol::Confidence::Reported,
            input_tokens: Some(tokens),
            output_tokens: None,
            reasoning_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            uncached_tokens: None,
            context_used: None,
            context_limit: Some(10_001),
            cost: None,
        }
    }

    #[test]
    fn rounds_up_and_compacts_only_enough_old_results_at_eighty_percent() -> Result<(), ByokError> {
        let mut tools = ToolConversation::new(ProviderFormat::OpenAiCompatible);
        read(&mut tools, "first.rs")?;
        read(&mut tools, "second.rs")?;
        let original = tools.bytes;
        for tokens in [8000, 8001] {
            tools.observe_request(Some(&measured(tokens)), None, 1_000_000);
            let status = tools
                .prepare_context(Default::default(), Default::default())?
                .ok_or_else(super::super::invalid)?;
            assert_eq!(status.threshold_tokens, 8001);
            assert_eq!(status.reached(), tokens == 8001);
            assert_eq!(tools.bytes < original, tokens == 8001);
        }
        let replay = tools.local_context(vec![])?.to_string();
        assert!(!replay.contains("END-first.rs"));
        assert!(replay.contains("END-second.rs"));
        Ok(())
    }

    #[test]
    fn successful_edits_pin_one_read_and_unseen_results_survive_pressure() -> Result<(), ByokError>
    {
        let mut tools = ToolConversation::new(ProviderFormat::OpenAiCompatible);
        for file in ["src/a.rs", "src/a.rs", "old.rs"] {
            read(&mut tools, file)?;
        }
        tools.observe_request(Some(&measured(7999)), None, 0);
        tools.note_edit("./src\\a.rs");
        read(&mut tools, "new.rs")?;
        tools.prepare_context(Default::default(), Default::default())?;
        let text = tools.local_context(vec![])?.to_string();
        assert_eq!(text.matches("END-src/a.rs").count(), 1);
        assert!(!text.contains("END-old.rs"));
        assert!(text.contains("END-new.rs"));
        Ok(())
    }

    #[test]
    fn disabled_automatic_and_explicit_thresholds_override_the_default() -> Result<(), ByokError> {
        let mut tools = ToolConversation::new(ProviderFormat::OpenAiCompatible);
        read(&mut tools, "keep.rs")?;
        for (auto_enabled, threshold_tokens) in [(false, Some(1)), (true, Some(9900)), (true, None)]
        {
            tools.observe_request(None, Some(10_000), 27_000);
            let config = CompressionConfig {
                auto_enabled,
                threshold_tokens,
                threshold_percent: None,
            };
            let budget = BudgetConfig {
                context_warn_percent: 90,
                ..Default::default()
            };
            tools.prepare_context(config, budget)?;
            assert_eq!(
                tools.summaries.is_empty(),
                auto_enabled && threshold_tokens.is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn bounded_digests_include_actual_lines_distinct_hits_and_middle_diagnostics() {
        let call = |name: &str| ModelCall {
            id: "x".into(),
            name: name.into(),
            arguments: json!({"path":"src/a.rs","root":"src"}),
        };
        let pad = "界".repeat(3000);
        for (name, text, markers) in [
            (
                "read_lines",
                format!("   44: {pad}\n   45: end\n[read_lines total_lines=45]"),
                ["src/a.rs", "44-45"],
            ),
            (
                "grep",
                format!("src/a.rs:4: {pad}\nsrc/b.rs:98: found"),
                ["src/a.rs:4", "src/b.rs:98"],
            ),
            (
                "run_workspace_command",
                format!(
                    "exit_code=2 elapsed_ms=9\nstdout:\n{pad}\nerror: missing src/b.rs:2\n{pad}"
                ),
                ["exit_code=2", "error: missing src/b.rs:2"],
            ),
        ] {
            let digest = stale_tool_summary(&call(name), &text);
            assert_eq!(digest, stale_tool_summary(&call(name), &text));
            assert!(
                digest.is_some_and(|d| d.len() < 1024 && markers.iter().all(|m| d.contains(m)))
            );
        }
    }
}
