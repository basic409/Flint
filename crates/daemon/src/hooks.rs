//! Adapter for the dedicated (blocking) BYOK workspace owner.
use super::{APPROVAL_WAIT, Turn};
use crate::{Result, now_ms};
use flint_core::{
    ApiKey, ByokError, ChatMessage, ChatRequest, MessageRole, ModelCall, NativeTools,
    hooks::{Context, Decision, Event, Hooks, Outcome, Step, Termination},
};
use flint_protocol::{Payload, TaskState};
use flint_storage::{
    History, PermissionRequestRecord, PermissionRequestState, PermissionRevocation,
};
use std::time::Instant;

const MAX_CONTINUATIONS: u32 = 2;

#[cfg(test)]
#[path = "../tests/byok/desktop/hooks.rs"]
mod tests;

pub(super) struct Lifecycle {
    hooks: Hooks,
    keys: Vec<ApiKey>,
    model: String,
    pending: bool,
    continuations: u32,
    executions: u32,
    delegation: Option<ModelCall>,
}

impl Lifecycle {
    pub fn freeze(turn: &Turn<'_>) -> Self {
        let hooks = Hooks::discover(turn.store, turn.workspace.root());
        let mut keys = turn.mcp.keys.clone();
        if let Some(key) = turn.config.key() {
            keys.push(key.clone());
        }
        if let Some(key) = turn
            .executor
            .as_ref()
            .and_then(|(executor, _)| executor.key())
        {
            keys.push(key.clone());
        }
        Self {
            hooks,
            keys,
            model: turn.chat.model.clone(),
            pending: false,
            continuations: 0,
            executions: 0,
            delegation: None,
        }
    }

    pub fn stage_answer(&self) -> bool {
        self.pending || self.hooks.controls_completion()
    }

    fn fire(&mut self, turn: &Turn<'_>, event: Event<'_>) -> Outcome {
        self.hooks.fire(
            &Context {
                conversation_id: &turn.task.session_id,
                model_name: &self.model,
                last_user_input: &turn.task.prompt,
                cwd: turn.workspace.root(),
                deadline: turn.allowance.deadline,
                cancelled: &|| turn.cancellation.is_cancelled(),
                redact: &|text| crate::desktop::redact(text, &self.keys),
            },
            event,
        )
    }

    fn inject(&mut self, chat: &mut ChatRequest, outcome: Outcome) -> Result<()> {
        match outcome.termination {
            Termination::Terminate => return Err(ByokError::Cancelled.into()),
            Termination::ForceContinue => self.pending = self.continuations < MAX_CONTINUATIONS,
            Termination::Default => {}
        }
        for step in outcome.inject_steps {
            let text = match step {
                Step::System(text) => {
                    let system = chat.system.get_or_insert_with(String::new);
                    system.push_str("\n\n");
                    system.push_str(&text);
                    continue;
                }
                Step::User(text) => text,
                Step::Error(text) => format!("[Hook error] {text}"),
            };
            chat.messages
                .push(ChatMessage::new(MessageRole::User, text));
        }
        Ok(())
    }

    pub fn start(&mut self, turn: &mut Turn<'_>) -> Result<()> {
        if !self.hooks.is_empty() && turn.writer.number() == 1 {
            let result = self.fire(turn, Event::SessionStart);
            self.inject(&mut turn.chat, result)?;
        }
        Ok(())
    }

    pub fn invocation(
        &mut self,
        turn: &mut Turn<'_>,
        child: Option<&mut ChatRequest>,
        number: u32,
        before: bool,
    ) -> Result<()> {
        if self.hooks.is_empty() {
            return Ok(());
        }
        let chat = child.as_deref().unwrap_or(&turn.chat);
        self.model.clone_from(&chat.model);
        let event = if before {
            Event::PreInvocation {
                invocation_num: number,
                initial_num_steps: chat.messages.len(),
            }
        } else {
            Event::PostInvocation {
                invocation_num: number,
            }
        };
        let result = self.fire(turn, event);
        self.inject(child.unwrap_or(&mut turn.chat), result)
    }

    pub fn stop(&mut self, turn: &mut Turn<'_>, reason: &str) -> Result<bool> {
        if self.hooks.is_empty() {
            return Ok(false);
        }
        self.executions += 1;
        let result = self.fire(
            turn,
            Event::Stop {
                execution_num: self.executions,
                termination_reason: reason,
                continuation_active: self.continuations != 0,
            },
        );
        if Instant::now() >= turn.allowance.deadline {
            return Err(ByokError::TimedOut.into());
        }
        if result.termination == Termination::Terminate {
            self.pending = false;
            return Ok(false);
        }
        self.inject(&mut turn.chat, result)?;
        if std::mem::take(&mut self.pending) && self.continuations < MAX_CONTINUATIONS {
            self.continuations += 1;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn before_tool(&mut self, turn: &Turn<'_>, call: &mut ModelCall) -> Outcome {
        self.fire(turn, Event::PreToolUse(call))
    }

    pub fn after_tool(
        &mut self,
        turn: &Turn<'_>,
        call: &ModelCall,
        success: bool,
        result: &mut String,
    ) {
        self.fire(
            turn,
            Event::PostToolUse {
                call,
                success,
                result,
            },
        );
    }

    pub fn delegated(&mut self, call: &ModelCall) {
        if !self.hooks.is_empty() {
            self.delegation = Some(ModelCall {
                name: call.name.clone(),
                id: call.id.clone(),
                arguments: call.arguments.clone(),
            });
        }
    }

    // Only the child's descriptive text may be filtered. The host adds
    // verification state, file names and statistics after the hook returns.
    pub fn report(&mut self, turn: &Turn<'_>, passed: bool, text: &mut String) {
        if let Some(call) = self.delegation.take() {
            self.model.clone_from(&turn.chat.model);
            self.after_tool(turn, &call, passed, text);
        }
    }

    /// A separate, consumed request bound to the final arguments. This ticket
    /// must never be passed into a native, plan, web or MCP permission check.
    pub fn refusal(
        &self,
        turn: &mut Turn<'_>,
        audit: &mut History,
        native: &NativeTools,
        id: &str,
        call: &ModelCall,
        outcome: Outcome,
    ) -> Result<Option<String>> {
        match outcome.decision {
            Decision::Allow => return Ok(None),
            Decision::Deny => {
                return Ok(Some(format!(
                    "Denied by hook. {}",
                    outcome.reason.unwrap_or_default()
                )));
            }
            Decision::Ask | Decision::ForceAsk => {}
        }
        let arguments = call.arguments.to_string();
        if arguments.len() > 16 * 1024 || !turn.workspace_valid() {
            return Ok(Some("Hook approval unavailable.".into()));
        }
        let task = turn.task;
        let now = now_ms()?;
        let mut hash = blake3::Hasher::new_derive_key("Flint hook approval v1");
        hash.update(call.name.as_bytes());
        hash.update(&[0]);
        hash.update(arguments.as_bytes());
        let request = PermissionRequestRecord {
            request_id: format!("hook-{}-{}-{id}", task.session_id, task.task_id),
            session_id: task.session_id.clone(),
            task_id: task.task_id.clone(),
            turn_id: task.turn_id.clone(),
            operation_fingerprint: *hash.finalize().as_bytes(),
            operation: "hook_approval".into(),
            target: call.name.clone(),
            arguments: vec![crate::desktop::redact(&arguments, &self.keys)],
            impact: "Hook requested confirmation for this tool call.".into(),
            risk: format!(
                "Flint will still check permissions. {}",
                outcome.reason.unwrap_or_default()
            ),
            created_at_ms: now,
            expires_at_ms: now.saturating_add(APPROVAL_WAIT.as_millis() as u64),
            state: PermissionRequestState::Pending,
            resolved_at_ms: None,
            consumed_at_ms: None,
        };
        let deadline = turn.allowance.deadline;
        let granted = turn.confirm(audit, id, &request, TaskState::AwaitingApproval, deadline)?;
        let approved = granted
            && !turn.cancellation.is_cancelled()
            && Instant::now() < deadline
            && turn.workspace_valid()
            && native.verify_root(turn.workspace.root()).is_ok()
            && audit.consume_permission_request(
                &request.request_id,
                &task.session_id,
                &task.task_id,
                request.operation_fingerprint,
                now_ms()?,
            )?;
        if granted && !approved {
            audit.revoke_permission_request(
                &request.request_id,
                &task.session_id,
                &task.task_id,
                PermissionRevocation::Invalidated,
                now_ms()?,
            )?;
        }
        turn.publish(Payload::ApprovalResolved {
            request_id: request.request_id,
            approved,
        })?;
        turn.publish(Payload::TaskStateChanged {
            state: TaskState::Running,
        })?;
        Ok((!approved).then(|| "Hook approval declined.".into()))
    }
}
