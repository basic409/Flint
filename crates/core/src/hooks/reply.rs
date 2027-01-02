use super::{Context, Decision, Event, Outcome, Step, Termination, invalid};
use serde_json::Value;
use std::io;

const INJECT_CHARS: usize = 8192;

impl Outcome {
    pub(super) fn merge(
        &mut self,
        ctx: &Context<'_>,
        event: &mut Event<'_>,
        value: Value,
        injected: &mut usize,
    ) -> io::Result<()> {
        let fields = value.as_object().ok_or_else(invalid)?;
        let only = |keys: &[&str]| fields.keys().all(|key| keys.contains(&key.as_str()));
        match event {
            Event::PreToolUse(call) => {
                let decision = match fields.get("decision").map(Value::as_str) {
                    None | Some(Some("allow")) => Decision::Allow,
                    Some(Some("ask")) => Decision::Ask,
                    Some(Some("force_ask")) => Decision::ForceAsk,
                    Some(Some("deny")) => Decision::Deny,
                    _ => return Err(invalid()),
                };
                if decision >= self.decision {
                    self.decision = decision;
                    self.reason = fields
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(|s| ctx.clean(s).chars().take(512).collect());
                }
                // A valid restriction survives a malformed optional payload.
                if !only(&["decision", "reason", "overwrite"])
                    || fields.get("reason").is_some_and(|v| !v.is_string())
                    || fields.get("overwrite").is_some_and(|v| !v.is_object())
                {
                    eprintln!("Flint hooks: invalid PreToolUse reply fields");
                    if !fields.contains_key("decision") {
                        return Err(invalid());
                    }
                    return Ok(());
                }
                if let Some(Value::Object(patch)) = fields.get("overwrite") {
                    let mut safe = Value::Object(patch.clone());
                    ctx.scrub(&mut safe);
                    if safe != value["overwrite"] {
                        return Err(invalid());
                    }
                    call.arguments
                        .as_object_mut()
                        .ok_or_else(invalid)?
                        .extend(patch.clone());
                }
            }
            Event::PostToolUse { result, .. } => {
                if !only(&["overwriteResult"]) {
                    return Err(invalid());
                }
                if let Some(text) = fields.get("overwriteResult") {
                    **result = ctx.clean(text.as_str().ok_or_else(invalid)?);
                }
            }
            _ => {
                if !only(&["injectSteps", "terminationBehavior"]) {
                    return Err(invalid());
                }
                let behavior = match fields.get("terminationBehavior").map(Value::as_str) {
                    None | Some(Some("")) => Termination::Default,
                    Some(Some("force_continue")) => Termination::ForceContinue,
                    Some(Some("terminate")) => Termination::Terminate,
                    _ => return Err(invalid()),
                };
                let mut steps = Vec::new();
                let mut used = *injected;
                if let Some(items) = fields.get("injectSteps") {
                    let items = items
                        .as_array()
                        .filter(|v| v.len() <= 32)
                        .ok_or_else(invalid)?;
                    for item in items {
                        let message = item
                            .as_object()
                            .filter(|o| o.len() == 1)
                            .ok_or_else(invalid)?;
                        let (kind, text) = message.iter().next().ok_or_else(invalid)?;
                        let text: String = ctx
                            .clean(text.as_str().ok_or_else(invalid)?)
                            .chars()
                            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                            .take(INJECT_CHARS - used)
                            .collect();
                        let wrap = match kind.as_str() {
                            "systemMessage" => Step::System,
                            "userMessage" => Step::User,
                            "errorMessage" => Step::Error,
                            _ => return Err(invalid()),
                        };
                        if !text.trim().is_empty() {
                            used += text.chars().count();
                            steps.push(wrap(text));
                        }
                    }
                }
                self.termination = self.termination.max(behavior);
                self.inject_steps.extend(steps);
                *injected = used;
            }
        }
        Ok(())
    }
}
