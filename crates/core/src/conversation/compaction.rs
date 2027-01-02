//! Local replay policy. Only replace tool result strings on the next request.
use super::{ModelCall, ToolConversation};
use crate::ByokError;
use flint_protocol::{BudgetConfig, CompressionConfig, Usage};
use std::fmt::Write;

const DEFAULT_WINDOW: u32 = 128 * 1024;
const BYTES_PER_TOKEN: usize = 3;
const RECENT_FILES: usize = 4;
const MAX_DIGEST_BYTES: usize = 1536;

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
    pub(super) result_bytes: usize,
    window: Option<u32>,
    warm: bool,
}

pub(super) fn path_key(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let key = normalized
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>()
        .join("/");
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
            result_bytes: 0,
            window: usage
                .and_then(|u| u.context_limit)
                .filter(|n| *n > 0)
                .or(window.filter(|n| *n > 0)),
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
        // Transcript growth includes the assistant's calls. Reported output
        // can include extra reasoning, but never the subsequent tool results.
        let growth = self
            .bytes
            .saturating_sub(last.bytes)
            .div_ceil(BYTES_PER_TOKEN);
        let reported = last
            .output
            .saturating_add(last.result_bytes.div_ceil(BYTES_PER_TOKEN));
        let watermark = ContextWatermark {
            window_tokens,
            used_tokens: last.input.saturating_add(growth.max(reported)),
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

// An oversized source line can be skipped by read_lines. Never describe a
// gap as a range that was actually read.
fn ranges(numbers: impl Iterator<Item = u64>) -> String {
    let mut numbers = numbers.peekable();
    let mut result = String::new();
    while let Some(first) = numbers.next() {
        let mut last = first;
        while numbers
            .next_if(|n| last.checked_add(1) == Some(*n))
            .is_some()
        {
            last += 1;
        }
        if !result.is_empty() {
            result.push(',');
        }
        let _ = write!(result, "{first}");
        if last != first {
            let _ = write!(result, "-{last}");
        }
    }
    result
}

fn grep_locations(digest: &mut String, text: &str) -> Option<()> {
    // Native search visits each file once. Group adjacent hits in that
    // order, splitting after the line number even for a Windows drive path.
    let (text, truncated) = text
        .strip_suffix("[search results truncated by size or match limits]\n")
        .map_or((text, false), |body| (body, true));
    let mut hits = text
        .lines()
        .map(|line| {
            let (path, line) = line.split_once(": ")?.0.rsplit_once(':')?;
            Some((path, line.parse::<u64>().ok()?))
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .peekable();
    while let Some(&(path, _)) = hits.peek() {
        let lines = ranges(std::iter::from_fn(|| {
            hits.next_if(|(file, _)| *file == path).map(|(_, n)| n)
        }));
        if digest.len() + path.len() + lines.len() + 2 > MAX_DIGEST_BYTES {
            return None;
        }
        let _ = write!(digest, "\n{path}:{lines}");
    }
    if truncated {
        digest.push_str("\n[search truncated]");
    }
    Some(())
}

fn command_digest(digest: &mut String, text: &str) {
    if let Some(status) = text.split_ascii_whitespace().next()
        && status.starts_with("exit_code=")
    {
        let _ = write!(digest, "\n{}", prefix(status, 64));
    }
    // A warning's source arrow or a passing "0 failed" test suite must
    // not displace a later failure. Pair locations with their diagnostic.
    let mut lines = text.lines().map(str::trim).peekable();
    let mut found = false;
    while let Some(line) = lines.next() {
        let lower = prefix(line, 512).to_ascii_lowercase();
        if ![
            "error:",
            "error[",
            "fatal:",
            "panic",
            "failed:",
            ": error ",
            "exception:",
        ]
        .iter()
        .any(|word| lower.contains(word))
            && !lower.starts_with("failed ")
            && !lower.ends_with(" ... failed")
        {
            continue;
        }
        let _ = write!(digest, "\n{}", prefix(line, 240));
        found = true;
        if let Some(location) = lines.next_if(|s| s.starts_with("-->")) {
            let _ = write!(digest, "\n{location}");
        }
        if digest.len() >= 512 {
            break;
        }
    }
    if !found {
        if let Some((_, stderr)) = text.rsplit_once("\nstderr:\n")
            && !stderr.trim().is_empty()
        {
            let _ = write!(digest, "\n{}", prefix(stderr.trim(), 360));
        } else if let Some((_, stdout)) = text.split_once("\nstdout:\n") {
            let _ = write!(digest, "\n{}", prefix(stdout, 320));
        }
    }
}

/// A bounded digest from the original tool text, before head/tail clipping
/// can hide diagnostics. Only select location metadata and short excerpts.
pub fn stale_tool_summary(call: &ModelCall, text: &str) -> Option<String> {
    if text.len() < 2048 {
        return None;
    }
    let path = |field: &str| call.arguments[field].as_str().unwrap_or_default();
    let mut digest = match call.name.as_str() {
        "read_lines" => {
            let lines = ranges(text.lines().filter_map(numbered));
            if lines.is_empty() {
                return None;
            }
            let flag = if text.ends_with(" truncated=true]") {
                " truncated"
            } else {
                ""
            };
            format!("[read_lines {} lines {lines}{flag}]", path("path"))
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
        "git_read" if !path("path").is_empty() => format!("[git_read {}]", path("path")),
        "run_workspace_command" | "windows_shell" | "git_read" => {
            format!("[{}]", call.name)
        }
        _ => return None,
    };

    if call.name == "grep" {
        grep_locations(&mut digest, text)?;
    } else if matches!(
        call.name.as_str(),
        "run_workspace_command" | "windows_shell" | "git_read"
    ) {
        command_digest(&mut digest, text);
    }
    if !digest.contains('\n') {
        digest.push('\n');
        digest.push_str(prefix(text, 320));
    }
    // Do not replace a long path with a misleading partial path.
    (digest.len() <= MAX_DIGEST_BYTES).then_some(digest)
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
        tools.note_edit("./src//.\\a.rs");
        read(&mut tools, "new.rs")?;
        tools.prepare_context(Default::default(), Default::default())?;
        let text = tools.local_context(vec![])?.to_string();
        assert_eq!(text.matches("END-src/a.rs").count(), 1);
        assert!(!text.contains("END-old.rs"));
        assert!(text.contains("END-new.rs"));
        Ok(())
    }

    #[test]
    fn reported_output_and_new_tool_results_both_count_toward_pressure() -> Result<(), ByokError> {
        let mut tools = ToolConversation::new(ProviderFormat::OpenAiCompatible);
        read(&mut tools, "old.rs")?;
        let mut usage = measured(6100);
        usage.output_tokens = Some(1000);
        usage.context_limit = Some(0);
        tools.observe_request(Some(&usage), Some(10_000), 0);
        read(&mut tools, "new.rs")?;
        let level = tools
            .prepare_context(Default::default(), Default::default())?
            .ok_or_else(super::super::invalid)?;
        assert!(level.reached() && level.used_tokens >= 8100);
        let text = tools.local_context(vec![])?.to_string();
        assert!(!text.contains("END-old.rs") && text.contains("END-new.rs"));
        Ok(())
    }

    #[test]
    fn repeated_assembly_preserves_prefix_and_identical_replay_bytes() -> Result<(), ByokError> {
        let assemble = || -> Result<String, ByokError> {
            let mut tools = ToolConversation::new(ProviderFormat::OpenAiCompatible);
            read(&mut tools, "old.rs")?;
            read(&mut tools, "keep.rs")?;
            let prefix = tools.prefix(Some("system"), &[])?;
            tools.observe_request(Some(&measured(8001)), None, 0);
            tools.prepare_context(Default::default(), Default::default())?;
            let once = tools.local_context(vec![])?.to_string();
            assert!(!once.contains("END-old.rs") && once.contains("END-keep.rs"));
            tools.prepare_context(Default::default(), Default::default())?;
            assert_eq!(prefix, tools.prefix(Some("system"), &[])?);
            assert_eq!(once, tools.local_context(vec![])?.to_string());
            Ok(once)
        };
        assert_eq!(assemble()?, assemble()?);
        Ok(())
    }

    #[test]
    fn automatic_compaction_never_expands_json_or_invents_an_error() -> Result<(), ByokError> {
        let mut tools = ToolConversation::new(ProviderFormat::OpenAiCompatible);
        tools.define("read_file", "read", json!({}));
        for summary in ["\n".repeat(80), "file reference".into()] {
            let round = tools.local_call("id", "read_file", json!({"path":"file"}))?;
            tools.append(round, vec![(true, "Error: ".repeat(20))])?;
            tools.remember_tool_summary(
                0,
                summary,
                Arc::new(AtomicBool::new(false)),
                Some("file"),
            )?;
        }
        let before = tools.bytes;
        tools.observe_request(Some(&measured(9000)), None, 0);
        tools.prepare_context(Default::default(), Default::default())?;
        assert!(tools.bytes < before);
        assert_eq!(tools.messages[1]["content"], "Error: ".repeat(20));
        assert_eq!(tools.messages[3]["content"], "file reference");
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
    fn summaries_preserve_long_paths_and_noncontiguous_locations() -> Result<(), ByokError> {
        let path = format!("C:\\{}file.rs", "子目录\\".repeat(30));
        let mut call = ModelCall {
            id: "id".into(),
            name: "read_lines".into(),
            arguments: json!({"path":path}),
        };
        let pad = "a".repeat(3000);
        let lines =
            format!("  44: {pad}\n  45: b\n  47: d\n[read_lines total_lines=99 truncated=true]");
        let digest = stale_tool_summary(&call, &lines).ok_or_else(super::super::invalid)?;
        assert!(digest.contains(&path) && digest.contains("44-45,47 truncated"));
        call.name = "grep".into();
        let hits =
            format!("{path}:1: {pad}\n{path}:2: b\n{path}:9: c\nb:2: d\nc:3: e\nd:4: f\ne:5: g");
        let digest = stale_tool_summary(&call, &hits).ok_or_else(super::super::invalid)?;
        assert!(digest.contains(&format!("{path}:1-2,9")) && digest.contains("e:5"));
        Ok(())
    }

    #[test]
    fn diagnostics_outlive_passing_suites_and_unrelated_source_arrows() -> Result<(), ByokError> {
        let call = ModelCall {
            id: "id".into(),
            name: "run_workspace_command".into(),
            arguments: json!({}),
        };
        let progress =
            "test result: ok. 0 failed\nwarning: unused\n --> src/ok.rs:1:1\n".repeat(60);
        let output = |elapsed| {
            format!(
                "exit_code=101 elapsed_ms={elapsed}\nstdout:\n{progress}\nstderr:\nerror[E1234]: missing name\n  --> src/error.rs:42:3\n{progress}"
            )
        };
        let digest = stale_tool_summary(&call, &output(100)).ok_or_else(super::super::invalid)?;
        assert!(digest.contains("exit_code=101") && digest.contains("error[E1234]: missing name"));
        assert!(digest.contains("src/error.rs:42:3") && !digest.contains("src/ok.rs"));
        assert_eq!(Some(digest), stale_tool_summary(&call, &output(900)));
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
