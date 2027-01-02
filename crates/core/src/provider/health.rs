//! Passive observations only. Never derive usage, request options or retry
//! decisions from these hints. A gateway is free to omit all of them.
use super::{ProviderFormat, UsageState};
use flint_protocol::ReasoningEffort;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct PassiveHealthObserver {
    high_effort: bool,
    top_p: Option<f64>,
    substitution: Option<(Family, Family)>,
    reported_zero: bool,
}

enum HealthSignal {
    TopPMismatch { observed: f64 },
    ModelSubstituted { requested: Family, returned: Family },
    ReasoningCollapsed,
}

impl HealthSignal {
    fn diagnostic(self) -> Value {
        match self {
            Self::TopPMismatch { observed } => {
                json!({"signal":"TopPMismatch", "observed":observed})
            }
            Self::ModelSubstituted {
                requested,
                returned,
            } => json!({
                "signal":"ModelSubstituted", "requested":requested.label(), "returned":returned.label()
            }),
            Self::ReasoningCollapsed => json!({"signal":"ReasoningCollapsed"}),
        }
    }
}

impl PassiveHealthObserver {
    pub(super) fn set_effort(&mut self, effort: Option<ReasoningEffort>) {
        self.high_effort = matches!(effort, Some(ReasoningEffort::High | ReasoningEffort::XHigh));
    }

    pub(super) fn observe(&mut self, format: ProviderFormat, requested: &str, frame: &Value) {
        // Only response envelopes. Never walk deltas, tools or arbitrary nested
        // objects that can contain lookalike fields from user/model content.
        let envelope = match format {
            ProviderFormat::OpenAiResponses => frame.get("response"),
            ProviderFormat::Anthropic => frame.get("message"),
            _ => None,
        };
        if format == ProviderFormat::Gemini {
            self.metadata(
                requested,
                frame["modelVersion"].as_str(),
                frame["topP"]
                    .as_f64()
                    .or_else(|| frame["generationConfig"]["topP"].as_f64()),
            );
        }
        for data in envelope.into_iter().chain([frame]) {
            self.metadata(requested, data["model"].as_str(), data["top_p"].as_f64());
        }
    }

    fn metadata(&mut self, requested: &str, model: Option<&str>, top_p: Option<f64>) {
        // Ignore invalid probabilities. Compare directly so 0.999999 is
        // inside the tolerance even after conversion to floating point.
        if self.top_p.is_none() {
            self.top_p = top_p.filter(|p| (0.0..1.0 - 1e-6).contains(p));
        }
        if self.substitution.is_none()
            && let Some(returned) = model
            && !requested.eq_ignore_ascii_case(returned)
            && let (Some(a), Some(b)) = (family(requested), family(returned))
            && a != b
        {
            self.substitution = Some((a, b));
        }
    }

    /// Billing carries known counts across partial updates. A new output
    /// total without a breakdown must not inherit an earlier diagnostic zero.
    pub(super) fn observe_usage(&mut self, format: ProviderFormat, usage: &Value) {
        if !self.high_effort || super::HEALTH.get().is_none() {
            return;
        }
        // Some gateways supply this breakdown even for Anthropic. Keep
        // nonstandard fields local to diagnostics.
        let breakdown = || {
            usage["output_tokens_details"]
                .get("reasoning_tokens")
                .or_else(|| usage.get("reasoning_tokens"))
        };
        let (output, count) = match format {
            ProviderFormat::OpenAiCompatible => (
                "completion_tokens",
                usage["completion_tokens_details"]
                    .get("reasoning_tokens")
                    .or_else(breakdown),
            ),
            ProviderFormat::Gemini => ("candidatesTokenCount", usage.get("thoughtsTokenCount")),
            ProviderFormat::OpenAiResponses | ProviderFormat::Anthropic => {
                ("output_tokens", breakdown())
            }
        };
        if !usage[output].is_null() || count.is_some() {
            self.reported_zero = count.and_then(Value::as_u64) == Some(0);
        }
    }

    // Only evaluate the final cumulative usage. An early zero can be revised
    // and an absent reasoning breakdown is never evidence of zero.
    pub(super) fn diagnostics(&self, usage: &UsageState) -> impl Iterator<Item = Value> {
        let collapsed =
            self.high_effort && matches!(usage.output_tokens, Some(500..)) && self.reported_zero;
        [
            self.top_p
                .map(|observed| HealthSignal::TopPMismatch { observed }),
            self.substitution
                .map(|(requested, returned)| HealthSignal::ModelSubstituted {
                    requested,
                    returned,
                }),
            collapsed.then_some(HealthSignal::ReasoningCollapsed),
        ]
        .into_iter()
        .flatten()
        .map(HealthSignal::diagnostic)
    }
}

/// Only static labels can leave the observer, even for hostile model IDs.
/// Comparing series and tiers also ignores vendor prefixes, dated snapshots
/// (both YYYY-MM-DD and YYYYMMDD), release numbers and "-latest" aliases.
#[derive(Debug, PartialEq, Clone, Copy)]
struct Family {
    series: &'static str,
    tier: Option<&'static str>,
}

impl Family {
    fn label(self) -> String {
        match self.tier {
            Some(tier) => format!("{}-{tier}", self.series),
            None => self.series.into(),
        }
    }
}

fn family(model: &str) -> Option<Family> {
    if model.len() > 256 {
        return None;
    }
    let id = model.rsplit('/').next()?;
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    let mut parts = id.split(['-', '_']);
    let first = parts.next()?;
    let mut series = [
        "gpt", "o1", "o3", "o4", "claude", "gemini", "deepseek", "qwen", "grok", "glm", "kimi",
        "llama",
    ]
    .into_iter()
    .find(|s| first.eq_ignore_ascii_case(s))?;
    if series == "gpt" {
        let version = parts.next()?;
        series = match version {
            "3.5" => "gpt-3.5",
            "4" => "gpt-4",
            "4o" | "4O" => "gpt-4o",
            "4.1" => "gpt-4.1",
            "5" => "gpt-5",
            "6" => "gpt-6",
            _ if version.starts_with("5.") => "gpt-5",
            _ if version.starts_with("6.") => "gpt-6",
            _ => return None,
        };
    }
    let tier = parts.rev().find_map(|part| {
        [
            "mini", "nano", "pro", "opus", "sonnet", "haiku", "flash", "lite", "turbo", "max",
        ]
        .into_iter()
        .find(|t| part.eq_ignore_ascii_case(t))
    });
    Some(Family { series, tier })
}
