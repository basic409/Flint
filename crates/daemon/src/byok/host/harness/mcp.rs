//! Only registered non-project services enter the executor catalog. The
//! coordinator, legacy restricted turns and the CLI cannot use this dispatcher.
use super::*;
use crate::desktop::redact;
use flint_core::{
    OperationClass, PermissionAction, PermissionContext, PermissionOperation, evaluate_permission,
    mcp::Client,
};
use flint_storage::{PermissionRequestRecord, PermissionRequestState};

#[derive(Default)]
pub(super) struct Catalog(Vec<Client>);

impl Catalog {
    pub(super) fn discover(&mut self, turn: &mut Turn<'_>, deadline: Instant) -> Result<()> {
        let end = deadline.min(Instant::now() + Duration::from_secs(15));
        for (server, digest) in &turn.mcp.servers {
            let peer = Client::discover(
                server.clone(),
                *digest,
                end.min(Instant::now() + Duration::from_secs(5)),
                &|| turn.cancellation.is_cancelled(),
                &turn.mcp_filter(server.endpoint.is_some()),
            );
            match peer {
                Ok(client) => self.0.push(client),
                Err(_) if turn.cancellation.is_cancelled() => {
                    return Err(ByokError::Cancelled.into());
                }
                Err(_) => {
                    turn.publish(Payload::Error {
                        code: "mcp_discovery_failed".into(),
                        message: format!(
                            "无法核验或发现 MCP 服务 {} 的工具，请检查登记。",
                            server.id
                        ),
                        retryable: false,
                    })?;
                    return Err(ByokError::Incomplete.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn define(
        &self,
        conversation: &mut ToolConversation,
        audit: &History,
    ) -> Result<()> {
        for peer in &self.0 {
            peer.define_enabled(conversation, &audit.mcp_disabled_tools(&peer.server.id)?);
        }
        Ok(())
    }
    pub(super) fn find(&mut self, wire: &str) -> Option<&mut Client> {
        self.0.iter_mut().find(|peer| peer.tool(wire).is_some())
    }
    pub(super) fn close(&mut self) -> Result<()> {
        let mut result = Ok(());
        for peer in &mut self.0 {
            result = result.and(peer.close().map_err(ExecutionError::Io));
        }
        result
    }
}

impl Turn<'_> {
    fn mcp_filter(&self, sse: bool) -> impl Fn(&str) -> bool {
        // Include the source repository even after binding an isolated checkout.
        let root = sse.then(|| self.workspace.root());
        let repository = match &self.workspace {
            Workspace::Isolated(tree) if sse => Some(tree.repository()),
            _ => None,
        };
        crate::desktop::mcp_filter(&self.mcp.keys, root.into_iter().chain(repository))
    }

    pub(super) fn outbound_arguments_safe(&self, args: &Value) -> bool {
        // Check decoded strings as well as the wire representation. A key
        // can carry the same private data as a value.
        fn check(value: &Value, safe: &impl Fn(&str) -> bool) -> bool {
            match value {
                Value::String(s) => safe(s),
                Value::Array(items) => items.iter().all(|item| check(item, safe)),
                Value::Object(fields) => fields.iter().all(|(k, v)| safe(k) && check(v, safe)),
                _ => true,
            }
        }
        check(args, &self.mcp_filter(true))
    }

    pub(super) fn execute_mcp(
        &mut self,
        peer: &mut Client,
        native: &NativeTools,
        audit: &mut History,
        id: &str,
        call: &ModelCall,
        deadline: Instant,
    ) -> Result<(bool, String)> {
        let refused = || Ok((false, "MCP operation refused.".into()));
        let task = self.task;
        let tool = peer.tool(&call.name).ok_or(ExecutionError::State)?;
        let permit = self.mcp.watch_tool(&call.name)?;
        let disabled = |db: &History| -> Result<bool> {
            Ok(db.mcp_disabled_tools(&peer.server.id)?.contains(&tool.name)
                || permit.strong_count() == 0)
        };
        let blocked = || Ok((false, "MCP tool disabled by user.".into()));
        if disabled(audit)? {
            return blocked();
        }
        let args = call.arguments.to_string();
        if !matches!(task.mode, AgentMode::SandboxAuto | AgentMode::FullAuto)
            || !call.arguments.is_object()
            || args.len() > 16384
            || redact(&args, &self.mcp.keys) != args
            || (peer.server.endpoint.is_some() && !self.outbound_arguments_safe(&call.arguments))
        {
            return refused();
        }
        if !self.workspace_valid() {
            return self.workspace_failure();
        }
        native.verify_root(self.workspace.root())?;
        let identity = serde_json::to_vec(&(
            &task.session_id,
            &task.turn_id,
            &task.task_id,
            id,
            &peer.server,
            peer.digest,
            &call.name,
            &call.id,
            &call.arguments,
        ))
        .map_err(|_| ExecutionError::State)?;
        // No project path, environment or filesystem authority is delegated.
        // Even a reviewed read-only peer needs L3 for free-form, nested input.
        let read_only = tool.permits_read_only(&call.arguments);
        let class = if read_only {
            OperationClass::ReadOnly
        } else {
            OperationClass::HighRisk
        };
        let operation = PermissionOperation::new(class, Vec::new(), false, identity);
        let check = |root: &Path, grant| {
            evaluate_permission(
                &PermissionContext {
                    mode: task.mode,
                    workspace_root: root,
                    plan_approved: false,
                    approved_plan_scope: &[],
                    can_intercept_effects: true,
                    approved_operation_fingerprint: grant,
                    snapshot_fingerprint: None,
                },
                &operation,
            )
        };
        let decision = check(self.workspace.root(), None);
        let Some(fingerprint) = decision.operation_fingerprint else {
            return refused();
        };
        match decision.action {
            PermissionAction::Allow if read_only || task.mode == AgentMode::FullAuto => {}
            PermissionAction::RequireApproval => {
                let now = now_ms()?;
                let mut arguments = peer.server.arguments.to_vec();
                arguments.push(tool.name.to_owned());
                arguments.push(args);
                let request = PermissionRequestRecord {
                    request_id: audit.mcp_request_id()?,
                    session_id: task.session_id.to_owned(),
                    task_id: task.task_id.to_owned(),
                    turn_id: task.turn_id.to_owned(),
                    operation_fingerprint: fingerprint,
                    operation: call.name.to_owned(),
                    target: peer.server.target().to_owned(),
                    arguments,
                    impact: format!(
                        "向已登记的本地服务 {} 发送本次参数，结果将进入会话并可能传给模型。",
                        peer.server.id
                    ),
                    risk: if peer.server.endpoint.is_some() {
                        "本机回环地址无法证明进程身份。若涉及项目写入、越界访问或影响不明，请拒绝。"
                    } else {
                        "外部服务以当前用户身份运行。若涉及项目写入、越界访问或影响不明，请拒绝。"
                    }
                    .into(),
                    created_at_ms: now,
                    expires_at_ms: now + APPROVAL_WAIT.as_millis() as u64,
                    state: PermissionRequestState::Pending,
                    resolved_at_ms: None,
                    consumed_at_ms: None,
                };
                let granted =
                    self.confirm(audit, id, &request, TaskState::AwaitingApproval, deadline)?;
                // A settings change during the human wait supersedes this approval.
                let now_disabled = disabled(audit)?;
                let valid = granted
                    && !now_disabled
                    && !self.cancellation.is_cancelled()
                    && Instant::now() < deadline
                    && self.workspace_valid()
                    && native.verify_root(self.workspace.root()).is_ok()
                    && check(self.workspace.root(), Some(fingerprint)).action
                        == PermissionAction::Allow;
                let approved = valid
                    && audit.consume_permission_request(
                        &request.request_id,
                        &task.session_id,
                        &task.task_id,
                        fingerprint,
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
                self.publish(Payload::ApprovalResolved {
                    request_id: request.request_id,
                    approved,
                })?;
                if self.cancellation.is_cancelled() {
                    return Err(ByokError::Cancelled.into());
                }
                self.publish(Payload::TaskStateChanged {
                    state: TaskState::Running,
                })?;
                if now_disabled {
                    return blocked();
                }
                if !approved {
                    return refused();
                }
            }
            _ => return refused(),
        }
        // Workspace verification can take time even for an auto-approved tool.
        if disabled(audit)? {
            return blocked();
        }
        let result = peer.call(
            &call.name,
            &call.arguments,
            deadline.min(Instant::now() + Duration::from_secs(30)),
            &|| self.cancellation.is_cancelled(),
        );
        if self.cancellation.is_cancelled() {
            return Err(ByokError::Cancelled.into());
        }
        match result {
            Ok((success, output)) => Ok((success, redact(&output, &self.mcp.keys))),
            Err(_) => {
                // Never retry or re-use the stream after an ambiguous invocation.
                self.publish(Payload::Error {
                    code: "mcp_call_unconfirmed".into(),
                    message: "MCP 调用结果未确认，请人工核对。".into(),
                    retryable: false,
                })?;
                Err(ByokError::Incomplete.into())
            }
        }
    }
}
