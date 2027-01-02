//! Opt-in command hooks for the blocking workspace turn owner.
//! Replies are constraints and data. They never supply native authority.
mod config;
mod matcher;
mod process;
mod reply;
pub(crate) mod trust;

use crate::ModelCall;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    time::Instant,
};

pub fn development_guide() -> &'static str {
    include_str!("GUIDE.md")
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    SessionStart,
    PreToolUse,
    PostToolUse,
    PreInvocation,
    PostInvocation,
    Stop,
}

impl Kind {
    fn parse(name: &str) -> Option<Self> {
        [
            Self::SessionStart,
            Self::PreToolUse,
            Self::PostToolUse,
            Self::PreInvocation,
            Self::PostInvocation,
            Self::Stop,
        ]
        .into_iter()
        .find(|kind| kind.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::PreInvocation => "PreInvocation",
            Self::PostInvocation => "PostInvocation",
            Self::Stop => "Stop",
        }
    }

    fn is_tool(self) -> bool {
        matches!(self, Self::PreToolUse | Self::PostToolUse)
    }
}

pub struct Context<'a> {
    pub conversation_id: &'a str,
    pub model_name: &'a str,
    pub last_user_input: &'a str,
    pub cwd: &'a Path,
    pub deadline: Instant,
    pub cancelled: &'a dyn Fn() -> bool,
    /// Host filter for known provider keys and other session-specific secrets.
    pub redact: &'a dyn Fn(&str) -> String,
}

impl Context<'_> {
    fn clean(&self, text: &str) -> String {
        let text = (self.redact)(text);
        let mut out = String::new();
        for line in text.split_inclusive('\n') {
            let safe = if line.to_ascii_lowercase().contains("token=") {
                "[redacted sensitive output]".to_owned()
            } else {
                crate::redact_line(line)
            };
            out.push_str(&safe);
            if line.ends_with('\n') && !safe.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }

    fn scrub(&self, value: &mut Value) {
        match value {
            Value::String(s) => *s = self.clean(s),
            Value::Array(items) => items.iter_mut().for_each(|v| self.scrub(v)),
            Value::Object(fields) => {
                fields.retain(|k, _| self.clean(k) == *k && !k.eq_ignore_ascii_case("token"));
                for v in fields.values_mut() {
                    self.scrub(v);
                }
            }
            _ => {}
        }
    }
}

/// Arguments and output are updated in order, before the next handler is called.
/// Always run the resulting call through normal dispatch and permission checks.
pub enum Event<'a> {
    SessionStart,
    PreToolUse(&'a mut ModelCall),
    PostToolUse {
        call: &'a ModelCall,
        success: bool,
        result: &'a mut String,
    },
    PreInvocation {
        invocation_num: u32,
        initial_num_steps: usize,
    },
    PostInvocation {
        invocation_num: u32,
    },
    Stop {
        execution_num: u32,
        termination_reason: &'a str,
        continuation_active: bool,
    },
}

impl Event<'_> {
    fn kind(&self) -> Kind {
        match self {
            Self::SessionStart => Kind::SessionStart,
            Self::PreToolUse(_) => Kind::PreToolUse,
            Self::PostToolUse { .. } => Kind::PostToolUse,
            Self::PreInvocation { .. } => Kind::PreInvocation,
            Self::PostInvocation { .. } => Kind::PostInvocation,
            Self::Stop { .. } => Kind::Stop,
        }
    }

    fn call(&self) -> Option<&ModelCall> {
        match self {
            Self::PreToolUse(call) => Some(call),
            Self::PostToolUse { call, .. } => Some(call),
            _ => None,
        }
    }

    fn input(&self, ctx: &Context<'_>) -> io::Result<Vec<u8>> {
        let mut input = json!({
            "conversationId":ctx.conversation_id,
            "modelName":ctx.model_name,
            "lastUserInput":ctx.clean(ctx.last_user_input),
            "hookEventName":self.kind().name(),
            "cwd":ctx.cwd.to_str().ok_or_else(invalid)?,
            "workspacePaths":[ctx.cwd.to_str().ok_or_else(invalid)?],
        });
        if let Some(call) = self.call() {
            input["toolCall"] = json!({"id":call.id, "name":call.name, "arguments":call.arguments});
            ctx.scrub(&mut input["toolCall"]);
        }
        match self {
            Self::SessionStart | Self::PreToolUse(_) => {}
            Self::PostToolUse {
                result, success, ..
            } => {
                input["toolResult"] = ctx.clean(result).into();
                input["error"] = if *success {
                    Value::Null
                } else {
                    input["toolResult"].clone()
                };
            }
            Self::PreInvocation {
                invocation_num,
                initial_num_steps,
            } => {
                input["invocationNum"] = (*invocation_num).into();
                input["initialNumSteps"] = (*initial_num_steps).into();
            }
            Self::PostInvocation { invocation_num } => {
                input["invocationNum"] = (*invocation_num).into();
            }
            Self::Stop {
                execution_num,
                termination_reason,
                continuation_active,
            } => {
                input["executionNum"] = (*execution_num).into();
                input["terminationReason"] = (*termination_reason).into();
                input["continuationActive"] = (*continuation_active).into();
            }
        }
        let mut bytes = serde_json::to_vec(&input).map_err(|_| invalid())?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

#[derive(Default, Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum Decision {
    #[default]
    Allow,
    Ask,
    ForceAsk,
    Deny,
}

#[derive(Default, Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum Termination {
    #[default]
    Default,
    ForceContinue,
    Terminate,
}

#[derive(Debug, PartialEq)]
pub enum Step {
    System(String),
    User(String),
    Error(String),
}

#[derive(Default, Debug)]
pub struct Outcome {
    pub decision: Decision,
    pub reason: Option<String>,
    pub inject_steps: Vec<Step>,
    pub termination: Termination,
}

#[derive(Default)]
pub struct Hooks {
    root: PathBuf,
    root_alias: Option<PathBuf>,
    trust: trust::Trust,
    handlers: Vec<config::Handler>,
    injected: usize,
}

impl Hooks {
    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }

    /// Only decisions that can arrive after streaming starts require staging.
    pub fn controls_completion(&self) -> bool {
        self.handlers
            .iter()
            .any(|handler| matches!(handler.kind, Kind::PostInvocation | Kind::Stop))
    }

    /// Blocking. Call only on a dedicated owner, outside the async runtime.
    pub fn fire(&mut self, ctx: &Context<'_>, mut event: Event<'_>) -> Outcome {
        let mut out = Outcome::default();
        let kind = event.kind();
        // Only substitute the exact spelling passed to discover. A different
        // cwd (including an isolated worktree) must pass its own path guards.
        let canonical = Context {
            cwd: &self.root,
            ..*ctx
        };
        let ctx = if self.root_alias.as_deref() == Some(ctx.cwd) {
            &canonical
        } else {
            ctx
        };
        for handler in &self.handlers {
            if handler.kind != kind
                || handler.matcher.as_ref().is_some_and(|matcher| {
                    event.call().is_none_or(|call| !matcher.matches(&call.name))
                })
            {
                continue;
            }
            let result = event
                .input(ctx)
                .and_then(|input| handler.run(self, ctx, input))
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|_| invalid()))
                .and_then(|value| out.merge(ctx, &mut event, value, &mut self.injected));
            if let Err(error) = result {
                eprintln!(
                    "Flint hooks: {} {} failed ({:?})",
                    kind.name(),
                    handler.name,
                    error.kind()
                );
                match &mut event {
                    Event::PreToolUse(_) => out.decision = Decision::Deny,
                    Event::PostToolUse { result, .. } => {
                        **result = "[hook output unavailable]".into()
                    }
                    _ => {}
                }
            }
        }
        out
    }
}
