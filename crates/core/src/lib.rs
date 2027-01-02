//! Native engine, tools and execution policy (Phase 2).

mod accounting;
mod conversation;
pub mod hooks;
mod http;
pub mod mcp;
pub mod memory;
mod native_tools;
mod path_guard;
mod permission;
pub mod plugins;
mod price_book;
mod provider;
pub mod retry;
mod runtime_env;
pub mod skills;
mod sse;
pub use conversation::{
    ContextWatermark, ModelCall, ToolConversation, ToolRound, stale_tool_summary,
};
mod stable_prefix;
mod stop_hook;
pub mod web_tools;
pub mod workspace_index;
pub mod worktree_cockpit;

pub use accounting::{
    AccountingError, BudgetWatermarks, ChargeGroups, CostAggregate, CostConversion, CostSubtotal,
    PriceSnapshot, SnapshotWrite, SpendWatermark, TurnBudget, UsageLedger, aggregate_costs,
    cache_write_pays_off, calculate_cost_snapshot,
};
pub use http::{
    ApiKey, ByokClient, ByokEventStream, CancellationToken, ChatMessage, ChatRequest, FetchedModel,
    MessageRole, PreparedStep, chat_endpoint, decode_image_chunk, thinking_budget,
};
pub use native_tools::{
    NativeToolCancellationToken, NativeToolContext, NativeToolError, NativeToolKind,
    NativeToolResult, NativeTools, WorkspaceCommand,
};
pub use path_guard::{GitRootIdentity, lock_directories};
pub use permission::{
    OperationClass, PermissionAction, PermissionContext, PermissionDecision, PermissionOperation,
    PermissionReason, evaluate_permission,
};
pub use price_book::{EffectivePrice, PriceBook, PriceBookError, PricePriority};
pub use provider::{ByokError, ByokSseDecoder, ProviderEvent, ProviderFormat, StreamMetadata};
pub use runtime_env::{
    RuntimeEnvError, WorkspaceRuntimeEnv, build_docker_argv, build_wsl_argv,
    validate_workspace_runtime_env, validate_workspace_runtime_path, windows_path_to_wsl,
};
pub use sse::{SseDecoder, SseError, SseFrame};
pub use stable_prefix::{
    PrefixChange, PrefixEntry, PrefixFingerprint, StablePrefixError, StablePrefixInput,
};
pub use stop_hook::{
    BudgetReason, CheckCommand, CheckResult, CliObserver, HookLimits, HookOutcome, PinnedCli,
    PinnedVerifier, ProcessCommandRunner, SandboxCheck, SandboxHook, StopHook, StopHookError,
    StopHookRunContext, StopHookRunIdentity, StopHookRunner, redact_line,
};
pub use web_tools::{
    BrowserInspectMode, BrowserInspectRequest, BrowserInspectResult, WebFetchRequest,
    WebFetchResult, WebRedirect, WebToolContext, WebToolError, WebToolOutcome,
    execute_browser_inspect, execute_web_fetch,
};
