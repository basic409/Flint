//! Current-user desktop control frames. No command is a journal payload.
use crate::{AgentMode, BackendControl, HistoryArtifact, ModelRole, Usage, WireU64};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ByokFormat {
    OpenAiCompatible,
    Anthropic,
    OpenAiResponses,
    Gemini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Off,
    Low,
    Medium,
    High,
    XHigh,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub format: ByokFormat,
    pub base_url: String,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub provider_id: String,
    pub model_id: String,
    pub display_name: String,
    pub context_limit: Option<u32>,
    /// Absent in older settings. Infer from the saved rates and multiplier.
    pub custom_pricing: Option<bool>,
    pub input_tier: Option<Box<crate::InputPriceTier>>,
    pub supports_reasoning: Option<bool>,
    /// Decimal USD per million tokens. Unspecified prices remain unknown.
    pub input_price: Option<String>,
    pub output_price: Option<String>,
    pub cache_read_price: Option<String>,
    pub cache_write_price: Option<String>,
    pub multiplier: String,
    pub enabled: bool,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub reasoning_effort: Option<ReasoningEffort>,
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleRouting {
    pub planner: Option<ModelRef>,
    pub executor: Option<ModelRef>,
    pub summarizer: Option<ModelRef>,
    /// Each role selects either its legacy model or an enabled CLI profile.
    #[serde(default)]
    pub planner_cli: Option<String>,
    #[serde(default)]
    pub executor_cli: Option<String>,
    #[serde(default)]
    pub summarizer_cli: Option<String>,
}

impl RoleRouting {
    pub fn target(&self, role: ModelRole) -> (Option<&ModelRef>, Option<&str>) {
        let (model, cli) = match role {
            ModelRole::Planner => (&self.planner, &self.planner_cli),
            ModelRole::Executor => (&self.executor, &self.executor_cli),
            ModelRole::Summarizer => (&self.summarizer, &self.summarizer_cli),
        };
        (model.as_ref(), cli.as_deref())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShortcutBinding {
    pub action: String,
    pub chord: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptTemplate {
    pub name: String,
    pub content: String,
    pub workspace_id: Option<u32>,
}

/// Display data only. A detection result never grants permission to run a check.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopHookPresetInfo {
    pub id: String,
    pub stack: String,
    pub label_zh: String,
    pub label_en: String,
    pub description_zh: String,
    pub description_en: String,
    pub program: String,
    pub args: Vec<String>,
    pub timeout_secs: u32,
    pub relative_workdir: String,
}

/// Decimal USD per million tokens. Unlisted rates remain unknown.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceCatalogEntry {
    pub provider: String,
    pub model_id: String,
    pub input_price: Option<String>,
    pub output_price: Option<String>,
    pub cache_read_price: Option<String>,
    pub cache_write_price: Option<String>,
    pub catalog_version: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub id: String,
    pub workspace_id: Option<u32>,
    pub program: String,
    pub arguments: Vec<String>,
    pub read_only: bool,
    /// Absent or null selects stdio. SSE requires an empty program and no arguments.
    pub endpoint: Option<String>,
}

impl McpServer {
    pub const MAX_DISABLED_TOOLS: usize = 256;

    pub fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 20
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }

    /// Tool names are case-sensitive identifiers. Keep the exact spelling from
    /// discovery through policy storage and dispatch, including the wire limit.
    pub fn valid_tool_name(id: &str, name: &str) -> bool {
        Self::valid_id(id)
            && !name.is_empty()
            && name.len() <= 64 - "mcp__".len() - id.len() - "__".len()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    }

    pub fn target(&self) -> &str {
        self.endpoint.as_deref().unwrap_or(&self.program)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CliEngineKind {
    Codex,
    ClaudeCode,
    Antigravity,
    Custom,
}

/// Display metadata and fixed argv only. Authentication belongs to the CLI.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliEngineProfile {
    pub id: String,
    pub name: String,
    pub kind: CliEngineKind,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub detected_version: Option<String>,
    pub enabled: bool,
    /// Display only. The host pins the full digest separately.
    pub verified_digest_short: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct DetectedCliEngine {
    pub kind: CliEngineKind,
    pub name: String,
    pub program_path: Option<String>,
    pub available: bool,
    pub version_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The server's declaration, independent of the user's approval.
    #[serde(default)]
    pub read_only_hint: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpServerStatus {
    Online,
    Offline,
    ConfigError,
    PendingApproval,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerHealth {
    pub id: String,
    pub status: McpServerStatus,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub tool_count: u32,
    #[serde(default)]
    pub tools: Vec<McpToolInfo>,
    /// Keep exclusions even when a tool is temporarily absent from tools/list.
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

/// With neither threshold specified, retain the original automatic waterline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompressionConfig {
    pub auto_enabled: bool,
    pub threshold_tokens: Option<u32>,
    pub threshold_percent: Option<u8>,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            auto_enabled: true,
            threshold_tokens: None,
            threshold_percent: None,
        }
    }
}

impl CompressionConfig {
    /// An explicit threshold uses the reported model window where available.
    pub fn threshold(self, window: usize) -> Option<usize> {
        self.threshold_tokens
            .map(|tokens| tokens as usize)
            .or_else(|| {
                self.threshold_percent
                    .map(|percent| (window as u64 * u64::from(percent)).div_ceil(100) as usize)
            })
    }

    pub fn is_valid(self) -> bool {
        matches!(
            (self.threshold_tokens, self.threshold_percent),
            (None, None | Some(1..=100)) | (Some(1..), None)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionState {
    Running,
    Completed,
    Partial,
    Empty,
    Failed,
}

/// Keep native limits convenient for Rust callers and preserve all digits on the wire.
mod optional_micros {
    use crate::WireU64;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(amount: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
        amount.map(WireU64).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
        Ok(Option::<WireU64>::deserialize(d)?.map(|amount| amount.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetConfig {
    pub context_warn_percent: u8,
    #[serde(with = "optional_micros")]
    pub session_budget_usd_micros: Option<u64>,
    #[serde(with = "optional_micros")]
    pub daily_budget_usd_micros: Option<u64>,
    pub confirm_before_over_budget: bool,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            context_warn_percent: 80,
            session_budget_usd_micros: None,
            daily_budget_usd_micros: None,
            confirm_before_over_budget: true,
        }
    }
}

impl BudgetConfig {
    pub fn is_valid(self) -> bool {
        (1..=100).contains(&self.context_warn_percent)
            && self.session_budget_usd_micros != Some(0)
            && self.daily_budget_usd_micros != Some(0)
    }
}

/// Known USD subtotals. A partial scope must never appear fully priced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetSummary {
    pub session_usd_micros: WireU64,
    pub daily_usd_micros: WireU64,
    pub session_has_unknown_cost: bool,
    pub daily_has_unknown_cost: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopSettings {
    #[serde(default)]
    pub cli_engines: Vec<CliEngineProfile>,
    #[serde(default)]
    pub budget: BudgetConfig,
    #[serde(default)]
    pub compression: CompressionConfig,
    pub shortcuts: Option<Vec<ShortcutBinding>>,
    pub providers: Vec<ProviderConfig>,
    pub models: Vec<ModelConfig>,
    pub routing: RoleRouting,
    pub left_width: u32,
    pub right_width: u32,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            cli_engines: Vec::new(),
            budget: BudgetConfig::default(),
            compression: CompressionConfig::default(),
            shortcuts: None,
            providers: Vec::new(),
            models: Vec::new(),
            routing: RoleRouting::default(),
            left_width: 248,
            right_width: 320,
        }
    }
}

fn default_network_disabled() -> bool {
    true
}

// Serde ignores extra fields on internally tagged unit variants. Decode the
// payload as an empty record so Native is as strict as the Dart decoder.
fn deserialize_native<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Native {}
    Native::deserialize(deserializer).map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum WorkspaceRuntimeEnv {
    #[default]
    #[serde(deserialize_with = "deserialize_native")]
    Native,
    Wsl2 {
        distro: String,
    },
    Docker {
        image: String,
        #[serde(default = "default_network_disabled")]
        network_disabled: bool,
        #[serde(default)]
        read_only_rootfs: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceMemoryDraft {
    pub title: String,
    pub content: String,
    pub pinned: bool,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize)]
pub struct WorkspaceMemory {
    pub id: u32,
    pub title: String,
    pub content: String,
    pub pinned: bool,
    pub enabled: bool,
    /// Unix time in milliseconds, assigned by the host.
    pub updated_at: WireU64,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum ExportFormat {
    Markdown,
    Json,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdatePhase {
    Checking,
    Current,
    Available,
    Downloading,
    Verifying,
    Ready,
    Failed,
}

/// The private preference key is one portable directory ID, never a path.
pub fn valid_plugin_dir_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn plugin_dir_name<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    if !valid_plugin_dir_name(&name) {
        return Err(serde::de::Error::custom("invalid plugin directory ID"));
    }
    Ok(name)
}

#[derive(Serialize, Deserialize)]
pub enum PluginScope {
    Workspace,
    Global,
}

/// The selected copy only. Hooks and MCP count configuration files, not commands.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginInfo {
    #[serde(deserialize_with = "plugin_dir_name")]
    pub dir_name: String,
    pub name: String,
    pub scope: PluginScope,
    pub shadows_global: bool,
    pub enabled: bool,
    pub enabled_override: Option<bool>,
    pub hooks: u8,
    pub skills: u32,
    pub rules: u32,
    pub mcp: u8,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginDiagnostic {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillSource {
    Workspace,
    User,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub relative_path: String,
    pub enabled: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceFileEntry {
    pub relative_path: String,
    pub is_dir: bool,
    /// Higher is better. Ties use the index's deterministic ordering.
    pub score: u32,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoalStatus {
    #[default]
    Active,
    Completed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalCriterion {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGoal {
    pub objective: String,
    #[serde(default)]
    pub criteria: Vec<GoalCriterion>,
    #[serde(default)]
    pub status: GoalStatus,
}

/// Deliberately no Debug. The credential only travels toward the daemon.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum DesktopCommand {
    ListWorkspaceFiles {
        workspace_id: u32,
        #[serde(default)]
        query: String,
        limit: u32,
    },
    ListSkills {
        #[serde(default)]
        workspace_id: Option<u32>,
    },
    GetSessionGoal {
        chat_id: String,
    },
    SetSessionGoal {
        chat_id: String,
        #[serde(default)]
        goal: Option<SessionGoal>,
    },
    ToggleGoalCriterion {
        chat_id: String,
        criterion_id: String,
        done: bool,
    },
    GetPriceCatalog {},
    DetectStopHookPresets {
        workspace_id: u32,
    },
    GetStopHook {
        workspace_id: u32,
    },
    /// Only a detected ID may be selected. Never accept a path or command line.
    SaveStopHook {
        workspace_id: u32,
        preset_id: String,
        timeout_secs: u32,
    },
    ClearStopHook {
        workspace_id: u32,
    },
    /// Without a workspace, inspect global bundles alone.
    ListPlugins {
        workspace_id: Option<u32>,
    },
    /// A private preference shared by directory ID. None restores the default.
    SetPluginEnabled {
        #[serde(deserialize_with = "plugin_dir_name")]
        dir_name: String,
        // An explicit null resets the preference. Omission is not a reset request.
        #[serde(deserialize_with = "Option::deserialize")]
        enabled: Option<bool>,
    },
    McpServers {},
    InspectMcpServer {
        id: String,
    },
    SetMcpToolPolicy {
        server_id: String,
        disabled_tools: Vec<String>,
    },
    RegisterMcp {
        server: McpServer,
    },
    ResolveMcp {
        request_id: String,
        approved: bool,
    },
    RemoveMcp {
        id: String,
    },
    PromptTemplates {
        workspace_id: Option<u32>,
    },
    SetShortcuts {
        shortcuts: Option<Vec<ShortcutBinding>>,
    },
    ServerInfo {},
    CheckUpdate {},
    UpdateStatus {},
    DownloadUpdate {
        version: String,
    },
    ApplyUpdate {
        version: String,
        desktop_pid: u32,
    },
    Shutdown {
        force: bool,
    },
    Sessions {
        before: Option<u32>,
        archived: Option<bool>,
    },
    SearchHistory {
        query: String,
        workspace_id: Option<u32>,
        limit: u32,
    },
    SearchSessions {
        query: String,
        workspace_id: Option<u32>,
        tag: Option<String>,
        pinned_only: bool,
        limit: u32,
    },
    SetSessionTags {
        session_id: String,
        tags: Vec<String>,
    },
    ListSessionTags {
        workspace_id: Option<u32>,
    },
    RenameSession {
        session_id: String,
        title: String,
    },
    ForkSession {
        session_id: String,
        #[serde(default)]
        up_to_turn_number: Option<u32>,
        #[serde(default)]
        title: Option<String>,
    },
    ArchiveSession {
        session_id: String,
        archived: bool,
    },
    PinSession {
        session_id: String,
        pinned: bool,
    },
    DeleteSession {
        session_id: String,
    },
    RenameWorkspace {
        workspace_id: u32,
        alias: Option<String>,
    },
    RemoveWorkspace {
        workspace_id: u32,
    },
    ExportSession {
        session_id: String,
        format: ExportFormat,
    },
    ContinueExport {
        session_id: String,
        format: ExportFormat,
        after: u32,
        through: u32,
    },
    Create {
        workspace_id: Option<u32>,
    },
    /// Provision the checkout before returning the new chat.
    CreateWorktreeSession {
        workspace_id: u32,
        base_branch: Option<String>,
    },
    AddWorkspace {
        root_path: String,
    },
    GitBranches {
        workspace_id: u32,
    },
    GitRemotes {
        workspace_id: u32,
    },
    /// Each write is a proposal. Only ResolveGit on the same connection can execute it.
    GitSwitchBranch {
        workspace_id: u32,
        branch: String,
        create: bool,
    },
    WorktreeCommit {
        session_id: String,
        turn_id: String,
        message: String,
    },
    WorktreeMerge {
        session_id: String,
        turn_id: String,
        target_branch: String,
    },
    /// Pin both sides of the projection. ResolveGit is still required.
    MergeWorktreeBack {
        workspace_id: u32,
        session_id: String,
        turn_id: String,
        target_branch: String,
        target_head: String,
        source_head: String,
        strategy: MergeStrategy,
    },
    WorktreeDiscard {
        session_id: String,
        turn_id: String,
        confirm: bool,
    },
    GitPush {
        workspace_id: u32,
        remote: String,
        source_branch: String,
        target_branch: String,
    },
    ResolveGit {
        request_id: String,
        approved: bool,
    },
    WorktreeSummary {
        session_id: String,
        turn_id: String,
    },
    /// Sorted by generated branch. Pass next_after verbatim until it is absent.
    ListWorkspaceWorktrees {
        workspace_id: u32,
        after: Option<String>,
    },
    /// Project the task working copy against a committed local target.
    /// Never include uncommitted edits from the primary checkout.
    PreflightMergeWorktree {
        workspace_id: u32,
        session_id: String,
        turn_id: String,
        target_branch: Option<String>,
    },
    /// Only paths from a freshly recomputed projection are eligible.
    WorktreeFileDiff {
        workspace_id: u32,
        session_id: String,
        turn_id: String,
        target_branch: String,
        target_head: String,
        source_head: String,
        path: String,
    },
    /// Omission (or null) is a preview. A write requires one branch from
    /// the inventory and a subsequent same-connection ResolveGit approval.
    PruneStaleWorktrees {
        workspace_id: u32,
        dry_run: Option<bool>,
        branch: Option<String>,
        after: Option<String>,
    },
    WorkspaceStatus {
        workspace_id: u32,
    },
    ListWorkspaceMemories {
        workspace_id: u32,
    },
    UpsertWorkspaceMemory {
        workspace_id: u32,
        /// Absent to create. An existing ID cannot move between workspaces.
        id: Option<u32>,
        memory: WorkspaceMemoryDraft,
    },
    DeleteWorkspaceMemory {
        workspace_id: u32,
        id: u32,
    },
    GetWorkspaceRuntimeEnv {
        workspace_id: u32,
    },
    SetWorkspaceRuntimeEnv {
        workspace_id: u32,
        env: WorkspaceRuntimeEnv,
    },
    SaveProvider {
        provider: ProviderConfig,
        credential: Option<String>,
    },
    RemoveProvider {
        provider_id: String,
    },
    TestProvider {
        provider_id: String,
    },
    FetchModels {
        provider_id: String,
    },
    SaveModel {
        model: ModelConfig,
    },
    RemoveModel {
        model: ModelRef,
    },
    SetRouting {
        routing: RoleRouting,
    },
    SetCompression {
        compression: CompressionConfig,
    },
    SetBudgetConfig {
        budget: BudgetConfig,
    },
    /// Omitting the session queries today's ledger alone (UTC).
    GetBudgetSummary {
        #[serde(default)]
        session_id: Option<String>,
    },
    SelectModel {
        session_id: String,
        model: Option<ModelRef>,
    },
    SelectPlanner {
        session_id: String,
        enabled: bool,
    },
    ProbeCliEngines {},
    SaveCliEngineProfile {
        profile: CliEngineProfile,
    },
    RemoveCliEngineProfile {
        id: String,
    },
    SelectSessionCliEngine {
        session_id: String,
        profile_id: Option<String>,
    },
    SelectCli {
        session_id: String,
    },
    SetWidths {
        left_width: u32,
        right_width: u32,
    },
    SelectMode {
        session_id: String,
        mode: AgentMode,
    },
    Control {
        session_id: String,
        command: BackendControl,
    },
    ReadArtifact {
        session_id: String,
        turn_id: String,
        call_id: String,
        offset: u32,
    },
    ReadTerminal {
        session_id: String,
        turn_id: String,
        /// Byte cursor, independent of the durable event journal.
        after: WireU64,
    },
    ReadUsage {
        session_id: String,
        /// Exclusive snapshot cursor from this session, independent of event replay.
        before_sequence: Option<WireU64>,
        limit: u32,
    },
    /// Explicit, session-only read. Paging individual requests never rescans history.
    ReadUsageTotals {
        session_id: String,
    },
    Changes {
        session_id: String,
        before: Option<u32>,
    },
    ListSessionSnapshots {
        session_id: String,
    },
    PreviewSnapshotDiff {
        session_id: String,
        snapshot_id: String,
    },
    RestoreSnapshot {
        session_id: String,
        snapshot_id: String,
    },
    /// Read-only check of one recorded checkout. Never take a path from the client.
    CheckWorktree {
        session_id: String,
        turn_id: String,
    },
    Undo {
        session_id: String,
        turn_id: String,
    },
    Redo {
        session_id: String,
        turn_id: String,
    },
    CompactContext {
        session_id: String,
    },
    CompactionStatus {
        session_id: String,
    },
    TrimTools {
        session_id: String,
    },
    /// Separate verb so a stale client cannot dispatch to the other engine.
    SendCli {
        session_id: String,
        turn_id: String,
        prompt: String,
    },
    /// Each chunk is independently base64 encoded. Offsets count decoded bytes.
    UploadImage {
        session_id: String,
        turn_id: String,
        image_id: String,
        mime_type: String,
        offset: u32,
        total_bytes: u32,
        data_base64: String,
    },
    DropImage {
        session_id: String,
        turn_id: String,
        image_id: String,
    },
    SendWithImages {
        mode: Option<AgentMode>,
        session_id: String,
        turn_id: String,
        role: ModelRole,
        prompt: String,
        image_ids: Vec<String>,
    },
    /// Attachments reference completed UploadImage chunks in this chat.
    QueueFollowUp {
        session_id: String,
        prompt: String,
        #[serde(default)]
        attachments: Option<Vec<FollowUpAttachment>>,
        #[serde(default)]
        mode: Option<AgentMode>,
    },
    CancelQueuedFollowUp {
        session_id: String,
        queue_id: String,
    },
    ClearFollowUpQueue {
        session_id: String,
    },
    GetFollowUpQueue {
        session_id: String,
    },
    Send {
        mode: Option<AgentMode>,
        session_id: String,
        turn_id: String,
        role: ModelRole,
        prompt: String,
    },
    Cancel {
        session_id: String,
        task_id: String,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Workspace {
    pub cli: Option<crate::BackendCapabilities>,
    pub workspace_id: u32,
    pub name: String,
    #[serde(default)]
    pub alias: Option<String>,
    pub root_path: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpAttachment {
    pub turn_id: String,
    pub image_id: String,
}

/// Both Create and ForkSession return the catalog summary in Created.
pub type SessionSummary = ChatSession;

#[derive(Serialize, Deserialize)]
pub struct ChatSession {
    #[serde(default)]
    pub parent_session_id: Option<String>,
    #[serde(default)]
    pub forked_from_turn: Option<u32>,
    pub pinned: Option<bool>,
    pub archived: Option<bool>,
    pub cli: Option<bool>,
    #[serde(default)]
    pub cli_engine_id: Option<String>,
    #[serde(default)]
    pub planner: Option<bool>,
    pub mode: Option<AgentMode>,
    pub workspace_id: Option<u32>,
    pub session_id: String,
    pub label: String,
    pub after: WireU64,
    pub model: Option<ModelRef>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
pub struct SearchHit {
    pub session_id: String,
    /// Zero identifies a title hit. Body hits use one-based turn numbers.
    pub turn_no: u32,
    pub title: String,
    /// Plain text. U+0002 / U+0003 surround matches, never interpret as HTML.
    pub snippet: String,
}

#[derive(Serialize, Deserialize)]
pub struct SessionSearchHit {
    pub session_id: String,
    pub title: String,
    /// Plain text. U+0002 / U+0003 surround matches, never interpret as HTML.
    pub snippet: String,
    /// Zero identifies a title hit. Body hits use one-based turn numbers.
    pub turn_no: u32,
    /// Character offset in the unmarked source text returned by the index.
    pub match_offset: u32,
    pub updated_at: WireU64,
    pub workspace_id: Option<u32>,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub archived: bool,
}

#[derive(Serialize, Deserialize)]
pub struct GitBranch {
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
}

#[derive(Serialize, Deserialize)]
pub struct GitRemote {
    pub name: String,
    pub url: String,
    pub push_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct GitCommit {
    pub hash: String,
    pub subject: String,
}

#[derive(Serialize, Deserialize)]
pub struct TurnWorktree {
    pub turn_id: String,
    pub path: String,
    pub branch: String,
    pub base_commit: String,
    /// Identity check at page load. None for older records not checked on this read.
    pub verified: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeStrategy {
    Squash,
    Merge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeCheck {
    /// A conflict-free projection. WorktreeMerge still requires its own
    /// reviewed commit, clean target, approvals and fast-forward checks.
    Clean,
    Conflicts,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PruneStatus {
    Eligible,
    Active,
    Dirty,
    Incomplete,
    Locked,
    Unverified,
}

#[derive(Serialize, Deserialize)]
pub struct WorktreeStats {
    pub head: String,
    /// Distinct staged, unstaged and non-ignored untracked paths.
    pub dirty_files: u32,
    /// Counts compare the merge base to the projected working copy.
    pub insertions: u32,
    pub deletions: u32,
    /// Commit counts exclude local edits.
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Serialize, Deserialize)]
pub struct WorkspaceWorktree {
    pub branch: String,
    pub base_commit: String,
    /// Absent for a retained checkout whose chat has been deleted.
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub turn_id: Option<String>,
    pub active: bool,
    pub stats: Option<WorktreeStats>,
    pub merge_check: MergeCheck,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeFile {
    pub path: String,
    /// Both counts are absent for binary blobs.
    pub insertions: Option<u32>,
    pub deletions: Option<u32>,
}

#[derive(Serialize, Deserialize)]
pub struct PruneCandidate {
    pub branch: String,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub status: PruneStatus,
}

#[derive(Serialize, Deserialize)]
pub struct FileChange {
    pub turn_id: String,
    pub number: u32,
    pub path: String,
    pub diff: HistoryArtifact,
    pub undone: bool,
    #[serde(default)]
    pub can_redo: Option<bool>,
}

#[derive(Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub snapshot_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub relative_path: String,
    pub created_at_ms: WireU64,
    pub existed_before: bool,
    pub size_bytes: WireU64,
}

/// The patch runs from the current file to the saved before-image.
#[derive(Serialize, Deserialize)]
pub struct SnapshotDiffPreview {
    pub snapshot_id: String,
    pub relative_path: String,
    pub unified_diff: String,
    /// Includes existence changes, even for an empty file.
    pub has_conflicts_or_drifted: bool,
    pub current_exists: bool,
}

/// A comparison with the last confirmed native edit, not a Git status or approval.
#[derive(Serialize, Deserialize)]
pub struct WorktreeFileCheck {
    pub path: String,
    pub matches: bool,
}

#[derive(Serialize, Deserialize)]
pub struct RemoteModel {
    pub input_token_limit: Option<u32>,
    pub model_id: String,
    pub display_name: String,
}

#[derive(Serialize, Deserialize)]
pub struct UsageEntry {
    pub sequence: WireU64,
    pub turn_no: u32,
    pub usage: Usage,
    /// Local observations only, never a provider cache miss explanation.
    pub prefix_changes: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct UsageAmount {
    pub currency: String,
    pub confidence: crate::Confidence,
    pub request_count: WireU64,
    pub amount: String,
}

#[derive(Serialize, Deserialize)]
pub struct UsageAmounts {
    pub subtotals: Vec<UsageAmount>,
    pub unknown_requests: WireU64,
}

#[derive(Serialize, Deserialize)]
pub struct SessionUsageTotals {
    pub request_count: WireU64,
    pub input_tokens: Option<WireU64>,
    pub output_tokens: Option<WireU64>,
    pub reasoning_tokens: Option<WireU64>,
    pub cache_read_tokens: Option<WireU64>,
    pub cache_write_tokens: Option<WireU64>,
    pub uncached_tokens: Option<WireU64>,
    pub original: UsageAmounts,
    pub display: UsageAmounts,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DesktopReply {
    WorkspaceFiles {
        entries: Vec<WorkspaceFileEntry>,
    },
    Skills {
        skills: Vec<SkillMeta>,
    },
    SessionGoal {
        chat_id: String,
        #[serde(default)]
        goal: Option<SessionGoal>,
    },
    DetectedCliEngines {
        engines: Vec<DetectedCliEngine>,
    },
    PriceCatalog {
        entries: Vec<PriceCatalogEntry>,
    },
    StopHookPresets {
        presets: Vec<StopHookPresetInfo>,
    },
    StopHook {
        preset: Option<Box<StopHookPresetInfo>>,
        /// Registration alone never grants approval for a launch.
        verifier_registered: bool,
    },
    Plugins {
        plugins: Vec<PluginInfo>,
        diagnostics: Vec<PluginDiagnostic>,
    },
    UpdateState {
        phase: UpdatePhase,
        current_version: String,
        version: Option<String>,
        notes: Option<String>,
        downloaded: u32,
        total: u32,
        error: Option<String>,
    },
    McpServers {
        servers: Vec<McpServer>,
    },
    McpServerHealth {
        health: McpServerHealth,
    },
    McpApproval {
        request_id: String,
        server: McpServer,
        digest: String,
        risk: String,
        expires_at_ms: WireU64,
    },
    PromptTemplates {
        templates: Vec<PromptTemplate>,
    },
    GitApproval {
        request_id: String,
        operation: String,
        target: String,
        arguments: Vec<String>,
        impact: String,
        risk: String,
        expires_at_ms: WireU64,
        commits: Vec<GitCommit>,
    },
    GitResult {
        operation: String,
        head: String,
        compare_url: Option<String>,
    },
    GitBranches {
        branches: Vec<GitBranch>,
    },
    GitRemotes {
        remotes: Vec<GitRemote>,
    },
    WorktreeSummary {
        session_id: String,
        turn_id: String,
        branch: String,
        base_commit: String,
        head: String,
        commits: Vec<GitCommit>,
        files_changed: u32,
        insertions: u32,
        deletions: u32,
        untracked: u32,
        dirty: bool,
        can_fast_forward: bool,
    },
    WorkspaceWorktrees {
        workspace_id: u32,
        target_branch: String,
        target_head: String,
        worktrees: Vec<WorkspaceWorktree>,
        next_after: Option<String>,
    },
    WorktreeFileDiff {
        session_id: String,
        turn_id: String,
        path: String,
        diff: String,
    },
    WorktreeMergePreflight {
        workspace_id: u32,
        session_id: String,
        turn_id: String,
        branch: String,
        target_branch: String,
        target_head: String,
        merge_base: String,
        stats: WorktreeStats,
        merge_check: MergeCheck,
        conflicts: Vec<String>,
        files: Vec<MergeFile>,
    },
    WorktreePrunePreview {
        workspace_id: u32,
        dry_run: bool,
        candidates: Vec<PruneCandidate>,
        next_after: Option<String>,
    },
    ImageProgress {
        next_offset: u32,
    },
    SearchResults {
        results: Vec<SearchHit>,
    },
    SessionSearchResults {
        results: Vec<SessionSearchHit>,
    },
    /// The desktop is still checking or restoring its search index.
    SearchIndexing {},
    SessionTags {
        tags: Vec<String>,
    },
    /// Concatenate in cursor order. A successful last page closes the document.
    Exported {
        content: String,
        next_after: Option<u32>,
        through: u32,
    },
    ServerInfo {
        version: String,
        executable: String,
        pid: u32,
    },
    ShutdownBusy {
        active_tasks: u32,
    },
    Sessions {
        sessions: Vec<ChatSession>,
        workspaces: Option<Vec<Workspace>>,
        next_before: Option<u32>,
        settings: DesktopSettings,
    },
    WorkspaceAdded {
        workspace: Workspace,
    },
    WorkspaceMemories {
        workspace_id: u32,
        memories: Vec<WorkspaceMemory>,
    },
    WorkspaceMemorySaved {
        workspace_id: u32,
        memory: WorkspaceMemory,
    },
    WorkspaceStatus {
        branch: Option<String>,
        /// True only for standalone, non-Git project directories.
        direct: Option<bool>,
    },
    WorkspaceRuntimeEnv {
        workspace_id: u32,
        env: WorkspaceRuntimeEnv,
    },
    Created {
        session: ChatSession,
    },
    FollowUpQueue {
        /// Present on enqueue, including immediate dispatch on an idle chat.
        queue_id: Option<String>,
        queue: crate::FollowUpQueueSnapshot,
    },
    Settings {
        settings: DesktopSettings,
    },
    ProviderStatus {
        status: u32,
    },
    Models {
        models: Vec<RemoteModel>,
    },
    ArtifactPage {
        text: String,
        next_offset: Option<u32>,
    },
    TerminalPage {
        /// Exclusive byte offset published at read time. Absent on older servers.
        published: Option<WireU64>,
        text: String,
        next: WireU64,
        dropped: WireU64,
        more: bool,
    },
    NoTerminal {},
    UsagePage {
        session_id: String,
        records: Vec<UsageEntry>,
        next_before_sequence: Option<WireU64>,
    },
    UsageTotals {
        session_id: String,
        totals: Box<SessionUsageTotals>,
    },
    BudgetSummary {
        session_id: Option<String>,
        summary: BudgetSummary,
    },
    Changes {
        files: Vec<FileChange>,
        next_before: Option<u32>,
        /// Recorded bindings for the turns on this page.
        worktrees: Option<Vec<TurnWorktree>>,
    },
    SessionSnapshots {
        snapshots: Vec<SnapshotEntry>,
        truncated: bool,
    },
    SnapshotDiff {
        preview: SnapshotDiffPreview,
    },
    SnapshotRestored {
        /// Absent if the file already matched at the point of restore.
        backup_snapshot_id: Option<String>,
    },
    WorktreeCheck {
        session_id: String,
        number: u32,
        worktree: TurnWorktree,
        files: Vec<WorktreeFileCheck>,
    },
    ContextCompaction {
        state: CompactionState,
    },
    Trimmed {
        count: u32,
    },
    Accepted {},
}
