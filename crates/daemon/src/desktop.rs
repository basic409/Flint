//! Desktop-only control plane. Runs on the bounded history worker. Network
//! reads and publication belong to the independent Ask owner, never a socket.
use crate::{
    ExecutionWorker,
    byok::{AskConfig, AskPricing, Engine, Profile, Route, SessionBackend, cli_capabilities},
};
use flint_core::{
    ApiKey, ChargeGroups, CostConversion, EffectivePrice, PriceBook, PricePriority, PriceSnapshot,
    ProviderFormat, chat_endpoint,
};
use flint_protocol::{
    AgentBackend, AgentMode, BackendControl, BackendError, BudgetSummary, ByokFormat,
    CompactionState, DesktopCommand, DesktopReply, DesktopSettings, ModelConfig, ModelRef,
    ModelRole, ProviderConfig, RemoteModel, SessionUsageTotals, StartTask, UsageEntry, WireU64,
};
use flint_storage::{CliAdapter, History, StoredText, UsageScope, VerifiedBlob};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::runtime::{Builder, Runtime};

mod compaction;
mod credentials;
mod engines;
mod export;
mod git;
pub(crate) fn redact_git_subject(text: &str) -> String {
    export::redact(text, &[])
}
mod images;
mod mcp;
pub(crate) mod memory;
mod preferences;
mod presets;
mod snapshots;
#[cfg(windows)]
pub(crate) mod updater;
pub(crate) use export::{redact, redact_chunk, session_mask};
pub(crate) use mcp::{Registrations, mcp_filter};
mod workbench;
pub(crate) use workbench::{goal_error, skill_constraint};
mod workspace;

use credentials::key_for;

fn rejected(reason: &str) -> BackendError {
    BackendError::Rejected {
        reason: reason.into(),
    }
}

fn unavailable<E>(_: E) -> BackendError {
    BackendError::Unavailable {
        reason: "本地会话服务暂不可用".into(),
    }
}

pub(crate) fn chat_number(session: &str) -> Option<u32> {
    let number = session.strip_prefix("chat-")?;
    if number.starts_with('0') || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

type Result<T> = std::result::Result<T, BackendError>;
const MAX_ACTIVE: usize = 4;

fn turn_worktree(
    turn_id: String,
    record: flint_storage::WorktreeRecord,
    verified: Option<bool>,
) -> Result<flint_protocol::TurnWorktree> {
    Ok(flint_protocol::TurnWorktree {
        verified,
        turn_id,
        path: dunce::simplified(Path::new(&record.checkout))
            .to_str()
            .ok_or_else(|| rejected("工作树路径无效"))?
            .into(),
        branch: record.branch,
        base_commit: record.base_commit,
    })
}

struct AdapterProject {
    id: u32,
    root: PathBuf,
    projects: Vec<flint_protocol::Workspace>,
}

impl AdapterProject {
    fn resolve(store: &Path, history: &History, project: &Path) -> crate::Result<Self> {
        use crate::ExecutionError::Workspace;
        let root = workspace::canonical(project).map_err(|_| Workspace)?;
        if root.starts_with(store)
            || store.starts_with(&root)
            || crate::worktree::overlaps_pool(store, &root)
        {
            return Err(Workspace);
        }
        let projects = history.workspaces()?;
        let id = projects
            .iter()
            .find(|item| Path::new(&item.root_path) == dunce::simplified(&root))
            .ok_or(Workspace)?
            .workspace_id;
        Ok(Self { id, root, projects })
    }

    fn directory(&self, store: &Path, directory: &Path) -> crate::Result<PathBuf> {
        use crate::ExecutionError::Workspace;
        let directory = workspace::canonical(directory).map_err(|_| Workspace)?;
        if directory.starts_with(store)
            || store.starts_with(&directory)
            || crate::worktree::overlaps_pool(store, &directory)
        {
            return Err(Workspace);
        }
        for item in &self.projects {
            let path = Path::new(&item.root_path);
            if dunce::simplified(&directory).starts_with(path)
                || path.starts_with(dunce::simplified(&directory))
            {
                return Err(Workspace);
            }
        }
        Ok(directory)
    }

    fn inspect(&self, directory: &Path, adapter: &CliAdapter) -> crate::Result<[u8; 32]> {
        let stop = flint_core::NativeToolCancellationToken::default();
        if adapter.worktree() && !crate::worktree::is_repository(&self.root, &stop)? {
            return Err(crate::ExecutionError::Workspace);
        }
        flint_core::PinnedCli::inspect_kind(
            &self.root,
            directory,
            adapter,
            &stop,
            Instant::now() + Duration::from_secs(10),
        )
        .map_err(|why| flint_core::StopHookError::Runner(why.into()).into())
    }
}

#[cfg(windows)]
struct AdapterInspection {
    project: AdapterProject,
    store: PathBuf,
    db: History,
    _guard: private_fs::PrivateDir,
}

#[cfg(windows)]
impl AdapterInspection {
    // Inspection must not acquire the execution lease, migrate the database,
    // recover tasks or disconnect pending approvals in a running daemon.
    fn open(store: &Path, project: &Path) -> crate::Result<Self> {
        let guard =
            private_fs::PrivateDir::open(store).map_err(|_| crate::ExecutionError::Workspace)?;
        let store = std::fs::canonicalize(store)?;
        let db = History::read_only(&store)?;
        let project = AdapterProject::resolve(&store, &db, project)?;
        Ok(Self {
            project,
            store,
            db,
            _guard: guard,
        })
    }
}

impl ExecutionWorker {
    /// Read the candidate image without registering it or starting a process.
    #[cfg(windows)]
    pub fn inspect_cli(store: &Path, project: &Path, directory: &Path) -> crate::Result<[u8; 32]> {
        Self::inspect_cli_adapter(store, project, directory, false)
    }

    #[cfg(windows)]
    pub fn inspect_cli_adapter(
        store: &Path,
        project: &Path,
        directory: &Path,
        adapter: impl Into<CliAdapter>,
    ) -> crate::Result<[u8; 32]> {
        let review = AdapterInspection::open(store, project)?;
        let directory = review.project.directory(&review.store, directory)?;
        review.project.inspect(&directory, &adapter.into())
    }

    /// Point-in-time diagnostic only. Each real launch still re-pins the image.
    #[cfg(windows)]
    pub fn cli_status(store: &Path, project: &Path) -> crate::Result<&'static str> {
        let review = AdapterInspection::open(store, project)?;
        let Some((path, expected)) = review.db.cli(review.project.id)? else {
            return Ok("unregistered");
        };
        let saved = Path::new(&path);
        let Ok(directory) = review.project.directory(&review.store, saved) else {
            return Ok("unavailable");
        };
        if directory != saved {
            return Ok("unavailable");
        }
        let adapter = review.db.cli_adapter(review.project.id)?;
        Ok(match review.project.inspect(&directory, &adapter) {
            Ok(digest) if digest == expected => "verified",
            Ok(_) => "changed",
            Err(_) => "unavailable",
        })
    }

    /// Trusted, offline host entry point. No IPC or model command can install an adapter.
    pub fn register_cli(&self, project: &Path, directory: &Path) -> crate::Result<()> {
        self.register_cli_checked(project, directory, None)
    }

    pub fn register_cli_checked(
        &self,
        project: &Path,
        directory: &Path,
        expected: Option<[u8; 32]>,
    ) -> crate::Result<()> {
        self.register_cli_adapter(project, directory, expected, false)
    }

    pub fn register_cli_adapter(
        &self,
        project: &Path,
        directory: &Path,
        expected: Option<[u8; 32]>,
        adapter: impl Into<CliAdapter>,
    ) -> crate::Result<()> {
        let adapter = adapter.into();
        if adapter.worktree() && expected.is_none() {
            return Err(crate::ExecutionError::Approval);
        }
        self.history.init_desktop()?;
        let project = AdapterProject::resolve(&self.store, &self.history, project)?;
        let directory = project.directory(&self.store, directory)?;
        let digest = project.inspect(&directory, &adapter)?;
        if expected.is_some_and(|reviewed| reviewed != digest) {
            return Err(flint_core::StopHookError::Runner(
                "CLI image differs from reviewed digest".into(),
            )
            .into());
        }
        self.history.register_cli_adapter(
            project.id,
            directory.to_str().ok_or(crate::ExecutionError::Workspace)?,
            digest,
            adapter,
        )?;
        Ok(())
    }

    pub fn register_verification(&self, project: &Path, directory: &Path) -> crate::Result<()> {
        use crate::ExecutionError::Workspace;
        use flint_core::{CheckCommand, NativeToolCancellationToken, PinnedVerifier};
        self.history.init_desktop()?;
        let project = AdapterProject::resolve(&self.store, &self.history, project)?;
        let directory = project.directory(&self.store, directory)?;
        let root = project.root;
        let stop = NativeToolCancellationToken::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let pin = |id: &str| -> crate::Result<_> {
            let path = directory.join(format!("{id}.exe"));
            let check = CheckCommand::new(
                id,
                path.to_str().ok_or(Workspace)?,
                vec![root.to_str().ok_or(Workspace)?.to_owned()],
            );
            PinnedVerifier::pin(&root, &check, &stop, deadline)
                .map_err(|why| flint_core::StopHookError::Runner(why.into()).into())
        };
        let build = pin("build")?;
        let test = pin("test")?;
        self.history.register_verifiers(
            project.id,
            directory.to_str().ok_or(Workspace)?,
            [build.digest(), test.digest()],
        )?;
        Ok(())
    }
}

fn format_of(provider: &ProviderConfig) -> ProviderFormat {
    match provider.format {
        ByokFormat::OpenAiCompatible => ProviderFormat::OpenAiCompatible,
        ByokFormat::Anthropic => ProviderFormat::Anthropic,
        ByokFormat::OpenAiResponses => ProviderFormat::OpenAiResponses,
        ByokFormat::Gemini => ProviderFormat::Gemini,
    }
}

fn endpoint(provider: &ProviderConfig) -> Result<String> {
    chat_endpoint(format_of(provider), &provider.base_url)
        .map_err(|_| rejected("请填写 HTTPS 或本机回环地址，移除查询参数与凭据"))
}

fn valid_rate(value: &str) -> bool {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    !whole.is_empty()
        && whole.len() <= 6
        && fraction.len() <= 8
        && !value.ends_with('.')
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
}

fn valid_label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn provider_for<'a>(settings: &'a DesktopSettings, id: &str) -> Result<&'a ProviderConfig> {
    settings
        .providers
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| rejected("厂商不存在"))
}

fn resolve<'a>(
    settings: &'a DesktopSettings,
    choice: &ModelRef,
) -> Result<(&'a ProviderConfig, &'a ModelConfig)> {
    let provider = provider_for(settings, &choice.provider_id)?;
    let model = settings
        .models
        .iter()
        .find(|m| {
            provider.enabled
                && m.enabled
                && m.provider_id == choice.provider_id
                && m.model_id == choice.model_id
        })
        .ok_or_else(|| rejected("请选择已启用的模型"))?;
    Ok((provider, model))
}

fn validate_target(
    settings: &DesktopSettings,
    target: (Option<&ModelRef>, Option<&str>),
) -> Result<()> {
    match target {
        (Some(model), None) => {
            resolve(settings, model)?;
        }
        (None, Some(id)) if settings.cli_engines.iter().any(|p| p.enabled && p.id == id) => {}
        (None, Some(_)) => return Err(rejected("CLI 已停用或删除")),
        (Some(_), Some(_)) => return Err(rejected("每个角色只能选择一个模型或 CLI")),
        (None, None) => return Err(rejected("请先在设置中配置编排模型")),
    }
    Ok(())
}

fn configure_provider(
    settings: &mut DesktopSettings,
    provider: ProviderConfig,
    credential: Option<String>,
) -> Result<Option<(String, String)>> {
    let destination = endpoint(&provider)?;
    if !valid_label(&provider.name) || !valid_label(&provider.id) {
        return Err(rejected("请检查厂商名称和标识"));
    }
    let current = settings.providers.iter_mut().find(|p| p.id == provider.id);
    let rotation = match credential {
        Some(value)
            if value.len() <= 4096
                && !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Some((provider.id.clone(), value))
        }
        None if let Some(old) = current.as_ref()
            && old.format == provider.format
            && endpoint(old)? == destination =>
        {
            None
        }
        _ => return Err(rejected("新增厂商或更改协议、地址时请填写 API Key")),
    };
    if let Some(existing) = current {
        *existing = provider;
    } else if settings.providers.len() < 64 {
        settings.providers.push(provider);
    } else {
        return Err(rejected("最多可保存 64 个厂商"));
    }
    Ok(rotation)
}

fn configure_model(settings: &mut DesktopSettings, model: ModelConfig) -> Result<()> {
    provider_for(settings, &model.provider_id)?;
    if !valid_label(&model.model_id)
        || !valid_label(&model.display_name)
        || model.context_limit == Some(0)
    {
        return Err(rejected("请检查模型标识、显示名和上下文容量"));
    }
    if !valid_rate(&model.multiplier)
        || [
            &model.input_price,
            &model.output_price,
            &model.cache_read_price,
            &model.cache_write_price,
        ]
        .into_iter()
        .flatten()
        .any(|s| !valid_rate(s))
    {
        return Err(rejected("请填写非负费率，最多 6 位整数和 8 位小数"));
    }
    if let Some(tier) = &model.input_tier {
        if model.custom_pricing != Some(true) || tier.starts_at == 0 {
            return Err(rejected("阶梯定价需开启自定义定价，起始输入量须为正整数"));
        }
        let rates = [
            &tier.input_price,
            &tier.output_price,
            &tier.cache_read_price,
            &tier.cache_write_price,
        ];
        if rates.iter().all(|rate| rate.is_none())
            || rates.into_iter().flatten().any(|rate| !valid_rate(rate))
        {
            return Err(rejected(
                "请填写至少一项有效的第二档单价，最多 6 位整数和 8 位小数",
            ));
        }
    }
    if let Some(existing) = settings
        .models
        .iter_mut()
        .find(|m| m.provider_id == model.provider_id && m.model_id == model.model_id)
    {
        *existing = model;
    } else if settings.models.len() < 512 {
        settings.models.push(model);
    } else {
        return Err(rejected("最多可保存 512 个模型"));
    }
    Ok(())
}

fn pricing(provider: &ProviderConfig, model: &ModelConfig) -> Result<Option<AskPricing>> {
    let custom = model.custom_pricing.unwrap_or_else(|| {
        model.multiplier != "1"
            || model.input_price.is_some()
            || model.output_price.is_some()
            || model.cache_read_price.is_some()
            || model.cache_write_price.is_some()
    });
    let (prices, priority, multiplier) = if custom {
        let prices = PriceSnapshot {
            source: "desktop".into(),
            input_tier: model.input_tier.clone(),
            version: "1".into(),
            effective_from_ms: None,
            currency: "USD".into(),
            input_price: model.input_price.clone(),
            output_price: model.output_price.clone(),
            cache_read_price: model.cache_read_price.clone(),
            cache_write_price: model.cache_write_price.clone(),
        };
        (
            prices,
            PricePriority::UserOverride,
            model.multiplier.clone(),
        )
    } else if let Some(prices) =
        PriceBook::reference_for_provider(&provider.id, &provider.name, &model.model_id)
    {
        (prices, PricePriority::Community, "1".into())
    } else {
        return Ok(None);
    };
    let book = PriceBook::new(vec![EffectivePrice {
        provider: model.provider_id.clone(),
        model: model.model_id.clone(),
        priority,
        effective_from_ms: crate::now_ms().map_err(unavailable)?,
        effective_until_ms: None,
        prices,
    }])
    .map_err(unavailable)?;
    Ok(Some(AskPricing {
        book,
        conversion: CostConversion {
            display_currency: "USD".into(),
            exchange_rate: "1".into(),
            multiplier,
        },
    }))
}

fn output_limit(context_limit: Option<u32>, thinking: u32) -> Result<u32> {
    // Leave at least half of the non-thinking window for input on small routes.
    let answer = context_limit.map_or(16_384, |limit| {
        (limit.saturating_sub(thinking) / 2).min(16_384)
    });
    if answer == 0 {
        return Err(rejected("上下文容量不足，请降低思考强度或检查模型配置"));
    }
    Ok(answer + thinking)
}

fn routes(
    owner: &ExecutionWorker,
    permits: &mcp::CallPermits,
    id: u32,
    role: ModelRole,
    policy: AgentMode,
) -> Result<crate::byok::TurnRoutes> {
    let db = &owner.history;
    let settings = db.desktop_settings().map_err(unavailable)?;
    let rules = workspace::rules(owner, id)?;
    let system = if rules.is_empty() {
        None
    } else {
        Some(
            rules
                .iter()
                .map(|rule| std::str::from_utf8(&rule.content))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(unavailable)?
                .join("\n\n"),
        )
    };
    let selected = db.chat_model(id).map_err(unavailable)?;
    let orchestrating = role == ModelRole::Planner;
    let target = |role: ModelRole| {
        let configured = settings.routing.target(role.clone());
        // Single-model choices override the default outside orchestration.
        // A local executor explicitly paired with a planner keeps its role
        // even if this chat previously selected a single API model.
        match (role, &selected) {
            (ModelRole::Executor, Some(model)) if !orchestrating || configured.1.is_none() => {
                (Some(model), None)
            }
            _ => configured,
        }
    };
    let build =
        |role: ModelRole, (model, cli): (Option<&ModelRef>, Option<&str>)| -> Result<Route> {
            if let Some(id) = cli {
                validate_target(&settings, (model, cli))?;
                return Ok(Route::Local {
                    driver: engines::driver(owner, id)?,
                    role,
                    system: system.clone(),
                });
            }
            let choice = model.ok_or_else(|| {
                rejected(match role {
                    ModelRole::Executor => "请为当前会话选择模型或设置默认执行模型",
                    ModelRole::Planner => "请先在设置中配置编排模型",
                    ModelRole::Summarizer => "请先在设置中配置摘要模型",
                })
            })?;
            let (provider, model) = resolve(&settings, choice)?;
            let reasoning_effort = choice
                .reasoning_effort
                .filter(|_| model.supports_reasoning != Some(false));
            let budget = if matches!(provider.format, ByokFormat::Anthropic | ByokFormat::Gemini) {
                reasoning_effort.map_or(0, flint_core::thinking_budget)
            } else {
                0
            };
            let context_limit = model
                .context_limit
                .or_else(|| PriceBook::default_context_limit(&model.model_id));
            Ok(Route::Api(AskConfig {
                format: format_of(provider),
                endpoint: endpoint(provider)?,
                api_key: key_for(db, provider)?,
                provider: provider.id.clone(),
                model: model.model_id.clone(),
                role,
                system: system.clone(),
                reasoning_effort,
                max_tokens: output_limit(context_limit, budget)?,
                timeout: Duration::from_secs(600),
                context_limit,
                pricing: pricing(provider, model)?,
            }))
        };
    let primary_target = target(role.clone());
    let primary = build(role.clone(), primary_target)?;
    if role == ModelRole::Executor
        && matches!(primary, Route::Local { .. })
        && policy != AgentMode::Ask
    {
        return Err(rejected("单独使用本地 CLI 时请先选择该引擎并使用只读问答"));
    }
    let executor = (role == ModelRole::Planner && policy != AgentMode::Ask)
        .then(|| build(ModelRole::Executor, target(ModelRole::Executor)))
        .transpose()?;
    let summarizer = if settings.compression.auto_enabled && role != ModelRole::Summarizer {
        let configured = target(ModelRole::Summarizer);
        // Keep the current API as the default. Never implicitly launch a CLI.
        let choice = match configured {
            (_, Some(_)) if role == ModelRole::Executor || executor.is_some() => Some(configured),
            (_, Some(_)) => None,
            (Some(model), _) if resolve(&settings, model).is_ok() => Some(configured),
            _ => primary_target.0.map(|model| (Some(model), None)),
        };
        choice
            .map(|choice| build(ModelRole::Summarizer, choice))
            .transpose()?
    } else {
        None
    };
    let mut mcp = mcp::Registrations::load(db, id, policy, permits)?;
    if (summarizer.is_some() || role == ModelRole::Summarizer) && mcp.keys.is_empty() {
        mcp.keys = mcp::keys(db)?;
    }
    if mcp.keys.is_empty() {
        mcp.keys.extend(
            std::iter::once(&primary)
                .chain(&executor)
                .chain(&summarizer)
                .filter_map(Route::key)
                .cloned(),
        );
    }
    Ok(crate::byok::TurnRoutes {
        chat_id: Some(id),
        mcp,
        rules,
        images: Vec::new(),
        primary,
        executor,
        summarizer,
    })
}

struct LastBudget {
    chat: Option<u32>,
    revision: (i64, i64, i64),
    summary: BudgetSummary,
}

pub(crate) struct Desktop {
    #[cfg(windows)]
    updater: updater::Updater,
    owner: ExecutionWorker,
    git: git::Pending,
    mcp: mcp::Pending,
    mcp_permits: mcp::CallPermits,
    uploads: images::Uploads,
    active: HashMap<String, SessionBackend>,
    compactions: compaction::Jobs,
    terminals: VecDeque<(String, String, flint_cli_host::Terminal)>,
    runtime: Runtime,
    page_blob: Option<VerifiedBlob>,
    last_budget: Option<LastBudget>,
}

pub(crate) struct Probe {
    format: ProviderFormat,
    base: String,
    key: ApiKey,
}

impl Probe {
    pub(crate) async fn run(self) -> Result<DesktopReply> {
        let client = flint_core::ByokClient::new().map_err(unavailable)?;
        let status = tokio::time::timeout(
            Duration::from_secs(3),
            client.probe(self.format, &self.base, &self.key),
        )
        .await
        .map_err(|_| rejected("连接超时"))?
        .map_err(|_| rejected("无法连接厂商，请检查地址和网络"))?;
        Ok(DesktopReply::ProviderStatus {
            status: u32::from(status),
        })
    }

    pub(crate) async fn fetch_models(self) -> Result<DesktopReply> {
        let client = flint_core::ByokClient::new().map_err(unavailable)?;
        let fetched = tokio::time::timeout(
            Duration::from_secs(4),
            client.list_models(self.format, &self.base, &self.key),
        )
        .await
        .map_err(|_| rejected("获取模型列表超时"))?
        .map_err(|error| match error {
            flint_core::ByokError::HttpStatus { status, .. } if status == 401 || status == 403 => {
                rejected("鉴权失败，请检查 API Key")
            }
            flint_core::ByokError::HttpStatus { status, .. } => {
                rejected(&format!("厂商返回 HTTP {status}，无法获取模型列表"))
            }
            flint_core::ByokError::EventBurst => rejected("模型列表响应过大"),
            flint_core::ByokError::InvalidField(_) => rejected("厂商返回的模型列表格式不受支持"),
            _ => rejected("无法连接厂商，请检查地址和网络"),
        })?;
        let models = fetched
            .into_iter()
            .map(|item| {
                let display_name = item.display_name.unwrap_or_else(|| item.id.clone());
                RemoteModel {
                    input_token_limit: item.input_token_limit,
                    model_id: item.id,
                    display_name,
                }
            })
            .collect();
        Ok(DesktopReply::Models { models })
    }
}

impl Desktop {
    pub(crate) fn open(store: &Path) -> crate::Result<Self> {
        // Acquire once. A second recovery pass would interrupt live sibling chats.
        let owner = ExecutionWorker::acquire(store)?;
        owner.history.init_desktop()?;
        owner.history.interrupt_git_approvals(crate::now_ms()?)?;
        owner.history.interrupt_mcp_approvals(crate::now_ms()?)?;
        #[cfg(windows)]
        flint_core::PinnedCli::recover_scratch(&owner.history)?;
        Ok(Self {
            owner,
            #[cfg(windows)]
            updater: updater::Updater::default(),
            git: git::Pending::default(),
            mcp: mcp::Pending::default(),
            mcp_permits: mcp::CallPermits::default(),
            uploads: images::Uploads::default(),
            active: HashMap::new(),
            compactions: compaction::Jobs::default(),
            terminals: VecDeque::new(),
            page_blob: None,
            last_budget: None,
            runtime: Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(2)
                .build()?,
        })
    }

    pub(crate) fn start_search_check(&self) -> crate::Result<tokio::sync::watch::Receiver<bool>> {
        let (signal, ready) = tokio::sync::watch::channel(false);
        self.owner.history.start_search_check(move || {
            signal.send_replace(true);
        })?;
        Ok(ready)
    }

    pub(crate) fn shutdown(mut self) -> crate::Result<()> {
        self.drain()
    }

    fn drain(&mut self) -> crate::Result<()> {
        let mut result = self
            .owner
            .history
            .interrupt_git_approvals(crate::now_ms()?)
            .map_err(Into::into);
        self.git.clear();
        self.mcp.clear();
        result = result.and(
            self.owner
                .history
                .interrupt_mcp_approvals(crate::now_ms()?)
                .map_err(Into::into),
        );
        // Signal every sibling before waiting for any one process tree.
        for backend in self.active.values() {
            result = result.and(backend.cancel_active());
        }
        self.compactions.shutdown();
        for (_, backend) in self.active.drain() {
            result = result.and(self.runtime.block_on(backend.shutdown()));
        }
        result
    }

    fn reap(&mut self) -> Result<()> {
        self.compactions.reap();
        let mut done = Vec::new();
        for (id, backend) in &self.active {
            if !backend.busy().map_err(unavailable)? {
                done.push(id.to_owned());
            }
        }
        for id in done {
            if let Some(backend) = self.active.remove(&id) {
                self.runtime
                    .block_on(backend.shutdown())
                    .map_err(unavailable)?;
            }
        }
        Ok(())
    }

    pub(crate) fn probe(&self, id: &str) -> Result<Probe> {
        let db = &self.owner.history;
        let settings = db.desktop_settings().map_err(unavailable)?;
        let provider = provider_for(&settings, id)?;
        Ok(Probe {
            format: format_of(provider),
            base: provider.base_url.clone(),
            key: key_for(db, provider)?,
        })
    }

    fn idle_chat(&mut self, session: &str) -> Result<u32> {
        let id = self.chat_id(session)?;
        self.reap()?;
        if self.compactions.running(session) {
            return Err(rejected("正在压缩上下文，请稍后再试"));
        }
        if self.active.contains_key(session) {
            return Err(rejected("请先结束此会话的当前任务或审批"));
        }
        Ok(id)
    }

    fn chat_id(&self, session: &str) -> Result<u32> {
        let id = chat_number(session).ok_or_else(|| rejected("无效会话"))?;
        if !self.owner.history.has_chat(id).map_err(unavailable)? {
            return Err(rejected("会话不存在"));
        }
        Ok(id)
    }

    fn budget_summary(
        &mut self,
        session: Option<&str>,
        cancelled: impl Fn() -> bool,
    ) -> Result<BudgetSummary> {
        if cancelled() {
            return Err(unavailable(()));
        }
        let db = &self.owner.history;
        let revision = db.budget_revision().map_err(unavailable)?;
        let chat = session.map(|s| self.chat_id(s)).transpose()?;
        if let Some(last) = &self.last_budget
            && last.chat == chat
            && last.revision == revision
        {
            return Ok(last.summary);
        }
        let summary = db
            .budget_summary(session, &cancelled)
            .map_err(unavailable)?;
        if db.budget_revision().map_err(unavailable)? != revision {
            // A WAL commit or UTC rollover raced the cursor. Refresh the
            // caller's snapshot once, without caching or starving busy stores.
            if let Some(id) = session {
                self.chat_id(id)?;
            }
            return db.budget_summary(session, cancelled).map_err(unavailable);
        }
        self.last_budget = Some(LastBudget {
            chat,
            revision,
            summary,
        });
        Ok(summary)
    }

    fn read_artifact(
        &mut self,
        session: &str,
        turn: &str,
        call: &str,
        offset: u32,
    ) -> Result<DesktopReply> {
        const PAGE: u64 = 16 * 1024;
        self.chat_id(session)?;
        let db = &self.owner.history;
        let body = db
            .chat_artifact(session, turn, call)
            .map_err(unavailable)?
            .ok_or_else(|| rejected("此轮次中没有该结果"))?;
        let invalid = || rejected("无效的 UTF-8 字节偏移");
        let start = u64::from(offset);
        let (text, total) = match body {
            StoredText::Inline(text) => {
                let value = text.as_str();
                let tail = value.get(offset as usize..).ok_or_else(invalid)?;
                (tail.to_owned(), value.len() as u64)
            }
            StoredText::External { hash, bytes, .. } => {
                if start >= bytes || bytes > u64::from(u32::MAX) {
                    return Err(invalid());
                }
                if offset == 0
                    || self
                        .page_blob
                        .as_ref()
                        .is_none_or(|blob| blob.hash() != hash)
                {
                    self.page_blob =
                        Some(db.blobs().open_verified_blob(hash).map_err(unavailable)?);
                }
                let blob = self
                    .page_blob
                    .as_mut()
                    .filter(|blob| blob.len() == bytes)
                    .ok_or_else(|| rejected("结果长度校验失败"))?;
                let data = blob.read_range(start, PAGE).map_err(unavailable)?;
                let text = match String::from_utf8(data) {
                    Ok(text) => text,
                    Err(error) => {
                        let utf8 = error.utf8_error();
                        if utf8.error_len().is_some()
                            || start + error.as_bytes().len() as u64 >= bytes
                        {
                            return Err(invalid());
                        }
                        // A code point may straddle two pages. Retry only the
                        // complete prefix, retaining the original allocation.
                        let mut data = error.into_bytes();
                        data.truncate(utf8.valid_up_to());
                        String::from_utf8(data).map_err(|_| invalid())?
                    }
                };
                (text, bytes)
            }
        };
        let end = start + text.len() as u64;
        let next_offset = (end < total).then_some(end as u32);
        if next_offset.is_none() {
            self.page_blob = None;
        }
        Ok(DesktopReply::ArtifactPage { text, next_offset })
    }

    fn update(&mut self, command: DesktopCommand) -> Result<DesktopReply> {
        let db = &mut self.owner.history;
        let mut settings = db.desktop_settings().map_err(unavailable)?;
        let previous = credentials::previous(db, &settings, &command)?;
        let mut rotation = None;
        match command {
            DesktopCommand::SaveProvider {
                provider,
                credential,
            } => rotation = configure_provider(&mut settings, provider, credential)?,
            DesktopCommand::RemoveProvider { provider_id } => {
                settings.providers.retain(|p| p.id != provider_id);
                settings.models.retain(|m| m.provider_id != provider_id);
            }
            DesktopCommand::SaveModel { model } => configure_model(&mut settings, model)?,
            DesktopCommand::RemoveModel { model } => settings
                .models
                .retain(|m| m.provider_id != model.provider_id || m.model_id != model.model_id),
            DesktopCommand::SetRouting { routing } => {
                for role in [
                    ModelRole::Planner,
                    ModelRole::Executor,
                    ModelRole::Summarizer,
                ] {
                    let target = routing.target(role);
                    if target != (None, None) {
                        validate_target(&settings, target)?;
                    }
                }
                settings.routing = routing;
            }
            DesktopCommand::SetBudgetConfig { budget } => {
                if !budget.is_valid() {
                    return Err(rejected("提醒比例应为 1% 到 100%，预算须大于零或留空"));
                }
                settings.budget = budget;
            }
            DesktopCommand::SetCompression { compression } => {
                if !compression.is_valid() {
                    return Err(rejected(
                        "请选择一种阈值，输入正整数 Token 数或 1% 到 100% 的比例",
                    ));
                }
                settings.compression = compression;
            }
            DesktopCommand::SetShortcuts { shortcuts } => {
                preferences::validate(shortcuts.as_deref().unwrap_or_default())?;
                settings.shortcuts = shortcuts;
            }
            DesktopCommand::SetWidths {
                left_width,
                right_width,
            } => {
                if !(200..=360).contains(&left_width) || !(260..=520).contains(&right_width) {
                    return Err(rejected("无效的侧栏宽度"));
                }
                settings.left_width = left_width;
                settings.right_width = right_width;
            }
            _ => return Err(rejected("无效设置指令")),
        }
        let mut routing = std::mem::take(&mut settings.routing);
        for item in [
            &mut routing.planner,
            &mut routing.executor,
            &mut routing.summarizer,
        ] {
            if item
                .as_ref()
                .is_some_and(|choice| resolve(&settings, choice).is_err())
            {
                *item = None;
            }
        }
        settings.routing = routing;
        credentials::save(db, &settings, rotation, previous)?;
        Ok(DesktopReply::Settings { settings })
    }

    fn workspace_root(&self, id: u32) -> Result<Option<std::path::PathBuf>> {
        let db = &self.owner.history;
        let root = db
            .chat_workspace(id)
            .map_err(unavailable)?
            .map(|workspace_id| workspace::root(db, workspace_id))
            .transpose()?;
        if root.as_ref().is_some_and(|root| {
            root.starts_with(&self.owner.store)
                || self.owner.store.starts_with(root)
                || crate::worktree::overlaps_pool(&self.owner.store, root)
        }) {
            return Err(rejected("工作区和 Flint 私有数据目录不能重叠"));
        }
        Ok(root)
    }

    fn git_root(&self, workspace_id: u32) -> Result<PathBuf> {
        let root = workspace::root(&self.owner.history, workspace_id)?;
        if root.starts_with(&self.owner.store)
            || self.owner.store.starts_with(&root)
            || crate::worktree::overlaps_pool(&self.owner.store, &root)
        {
            return Err(rejected("工作区和 Flint 私有数据目录不能重叠"));
        }
        Ok(root)
    }

    fn task_tree(&mut self, session: &str, turn: &str) -> Result<crate::Worktree> {
        let id = self.idle_chat(session)?;
        let root = self
            .workspace_root(id)?
            .ok_or_else(|| rejected("会话未绑定工作区"))?;
        let record = self
            .owner
            .history
            .desktop_worktree(session, turn)
            .map_err(unavailable)?
            .ok_or_else(|| rejected("该轮次没有登记任务工作树"))?;
        crate::Worktree::reopen_desktop(&root, &self.owner.store, session, turn, &record)
            .map_err(|_| rejected("无法核验任务工作树、分支或基准，请检查后刷新"))
    }

    fn check_worktree(
        &self,
        session_id: String,
        turn_id: String,
        cancelled: impl Fn() -> bool,
    ) -> Result<DesktopReply> {
        let deadline = Instant::now() + Duration::from_secs(4);
        let root = self
            .workspace_root(self.chat_id(&session_id)?)?
            .ok_or_else(|| rejected("会话未绑定工作区"))?;
        if let Some(backend) = self.active.get(&session_id)
            && backend.busy().map_err(unavailable)?
        {
            return Err(rejected("请等当前任务结束后核验"));
        }
        let record = self
            .owner
            .history
            .desktop_worktree(&session_id, &turn_id)
            .map_err(unavailable)?
            .ok_or_else(|| rejected("该轮次没有登记任务工作树"))?;
        let mismatch = || rejected("无法核验任务工作树、分支或基准，请检查后刷新");
        let tree = crate::Worktree::reopen_desktop(
            &root,
            &self.owner.store,
            &session_id,
            &turn_id,
            &record,
        )
        .map_err(|_| mismatch())?;
        let native = flint_core::NativeTools::open(
            tree.root(),
            History::read_only(&self.owner.store).map_err(unavailable)?,
        )
        .map_err(|_| mismatch())?;
        native.verify_root(tree.root()).map_err(|_| mismatch())?;
        let (number, files) = native
            .check_worktree_files(&session_id, &turn_id, &cancelled, deadline)
            .map_err(|_| rejected("无法核验本轮文件，请检查文件和撤销状态后刷新"))?;
        if cancelled() || Instant::now() >= deadline {
            return Err(rejected("核验已取消或超时，请重试"));
        }
        Ok(DesktopReply::WorktreeCheck {
            session_id,
            number,
            worktree: turn_worktree(turn_id, record, Some(true))?,
            files,
        })
    }

    fn usage_totals(
        &self,
        session_id: String,
        cancelled: impl Fn() -> bool,
    ) -> Result<DesktopReply> {
        use flint_storage::HistoryError;
        self.chat_id(&session_id)?;
        let mut original = ChargeGroups::default();
        let mut display = ChargeGroups::default();
        let invalid = |_| HistoryError::Invalid("invalid usage amount");
        let tokens = self
            .owner
            .history
            .usage_totals_with(UsageScope::Session(&session_id), |usage| {
                // The IPC timeout drops the receiver. Release the snapshot and
                // the history worker instead of finishing an abandoned scan.
                if cancelled() {
                    return Err(HistoryError::Invalid("cancelled usage query"));
                }
                let cost = usage.cost.as_ref();
                original
                    .include(cost.and_then(|c| {
                        Some((
                            &c.confidence,
                            c.currency.as_str(),
                            c.original_cost.as_deref()?,
                        ))
                    }))
                    .map_err(invalid)?;
                display
                    .include(cost.and_then(|c| {
                        Some((
                            &c.confidence,
                            c.display_currency.as_str(),
                            c.display_cost.as_deref()?,
                        ))
                    }))
                    .map_err(invalid)
            })
            .map_err(unavailable)?;
        Ok(DesktopReply::UsageTotals {
            session_id,
            totals: Box::new(SessionUsageTotals {
                request_count: WireU64(tokens.request_count),
                input_tokens: tokens.input_tokens.map(WireU64),
                output_tokens: tokens.output_tokens.map(WireU64),
                reasoning_tokens: tokens.reasoning_tokens.map(WireU64),
                cache_read_tokens: tokens.cache_read_tokens.map(WireU64),
                cache_write_tokens: tokens.cache_write_tokens.map(WireU64),
                uncached_tokens: tokens.uncached_tokens.map(WireU64),
                original: original.finish(),
                display: display.finish(),
            }),
        })
    }

    #[cfg(test)]
    fn execute(
        &mut self,
        command: DesktopCommand,
        cancelled: impl Fn() -> bool,
    ) -> Result<DesktopReply> {
        self.execute_connected(command, std::sync::Weak::new(), cancelled)
    }

    pub(crate) fn execute_connected(
        &mut self,
        command: DesktopCommand,
        connection: std::sync::Weak<()>,
        cancelled: impl Fn() -> bool,
    ) -> Result<DesktopReply> {
        // The CLI probes ServerInfo before exporting or reading usage. None of
        // those requests should persist revocations or remove staged uploads.
        if !matches!(
            command,
            DesktopCommand::ServerInfo {}
                | DesktopCommand::ListPlugins { .. }
                | DesktopCommand::ListWorkspaceWorktrees { .. }
                | DesktopCommand::PreflightMergeWorktree { .. }
                | DesktopCommand::WorktreeFileDiff { .. }
                | DesktopCommand::PruneStaleWorktrees {
                    dry_run: None | Some(true),
                    ..
                }
                | DesktopCommand::ReadUsageTotals { .. }
                | DesktopCommand::ExportSession { .. }
                | DesktopCommand::ContinueExport { .. }
        ) {
            self.expire_git()?;
            self.expire_mcp()?;
            self.uploads.expire();
        }
        let db = &self.owner.history;
        match command {
            DesktopCommand::GetPriceCatalog {} => Ok(presets::price_catalog()),
            DesktopCommand::DetectStopHookPresets { workspace_id } => {
                Ok(DesktopReply::StopHookPresets {
                    presets: self.detect_stop_hooks(workspace_id)?,
                })
            }
            DesktopCommand::GetStopHook { workspace_id } => self.stop_hook_status(workspace_id),
            DesktopCommand::SaveStopHook {
                workspace_id,
                preset_id,
                timeout_secs,
            } => self.save_stop_hook(workspace_id, &preset_id, timeout_secs),
            DesktopCommand::ClearStopHook { workspace_id } => {
                db.set_stop_hook_preset(workspace_id, None)
                    .map_err(unavailable)?;
                self.stop_hook_status(workspace_id)
            }
            DesktopCommand::ListPlugins { workspace_id } => {
                workspace::list_plugins(&self.owner, workspace_id)
            }
            DesktopCommand::SetPluginEnabled { dir_name, enabled } => {
                self.owner
                    .set_plugin_enabled(&dir_name, enabled)
                    .map_err(|_| rejected("无法保存插件偏好，请检查插件目录名和个人配置权限"))?;
                Ok(DesktopReply::Accepted {})
            }
            #[cfg(windows)]
            DesktopCommand::CheckUpdate {} => self.updater.check(),
            #[cfg(windows)]
            DesktopCommand::UpdateStatus {} => Ok(self.updater.status()),
            #[cfg(windows)]
            DesktopCommand::DownloadUpdate { version } => {
                self.updater.download(&version, &self.owner.store)
            }
            #[cfg(windows)]
            DesktopCommand::ApplyUpdate {
                version,
                desktop_pid,
            } => {
                self.reap()?;
                let active =
                    self.active.len() + self.compactions.len() + self.git.len() + self.mcp.len();
                if active > 0 {
                    return Ok(DesktopReply::ShutdownBusy {
                        active_tasks: active as u32,
                    });
                }
                self.updater.require_ready(&version)?;
                self.drain().map_err(unavailable)?;
                self.owner.history.checkpoint_wal().map_err(unavailable)?;
                self.updater.apply(desktop_pid, cancelled)?;
                Ok(DesktopReply::Accepted {})
            }
            #[cfg(not(windows))]
            DesktopCommand::CheckUpdate {}
            | DesktopCommand::UpdateStatus {}
            | DesktopCommand::DownloadUpdate { .. }
            | DesktopCommand::ApplyUpdate { .. } => Err(rejected("当前平台没有可用的桌面便携包")),
            DesktopCommand::RegisterMcp { server } => {
                self.propose_mcp(server, connection, &cancelled)
            }
            DesktopCommand::ResolveMcp {
                request_id,
                approved,
            } => self.resolve_mcp(&request_id, approved, connection, &cancelled),
            DesktopCommand::RemoveMcp { id } => self.remove_mcp(&id),
            DesktopCommand::InspectMcpServer { id } => self.probe_mcp(id, &cancelled),
            DesktopCommand::SetMcpToolPolicy {
                server_id,
                disabled_tools,
            } => self.set_mcp_tool_policy(&server_id, disabled_tools),
            DesktopCommand::McpServers {} => Ok(DesktopReply::McpServers {
                servers: db
                    .mcp_servers()
                    .map_err(unavailable)?
                    .into_iter()
                    .map(|(s, _)| s)
                    .collect(),
            }),
            DesktopCommand::PromptTemplates { workspace_id } => {
                self.templates(workspace_id, &cancelled)
            }
            DesktopCommand::UploadImage {
                session_id,
                turn_id,
                image_id,
                mime_type,
                offset,
                total_bytes,
                data_base64,
            } => {
                let id = self.chat_id(&session_id)?;
                if db.chat_uses_cli(id).map_err(unavailable)? {
                    return Err(rejected("CLI 会话不支持图片"));
                }
                self.uploads.append(
                    &self.owner.store,
                    session_id,
                    turn_id,
                    image_id,
                    images::Chunk {
                        mime_type,
                        offset,
                        total_bytes,
                        data_base64,
                    },
                )
            }
            DesktopCommand::DropImage {
                session_id,
                turn_id,
                image_id,
            } => {
                self.chat_id(&session_id)?;
                self.uploads
                    .remove(&session_id, Some(&turn_id), Some(&image_id));
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::ServerInfo {} => Ok(DesktopReply::ServerInfo {
                version: env!("CARGO_PKG_VERSION").into(),
                executable: std::env::current_exe()
                    .map_err(unavailable)?
                    .to_string_lossy()
                    .into_owned(),
                pid: std::process::id(),
            }),
            DesktopCommand::Shutdown { force } => {
                if !force {
                    self.reap()?;
                    let active = self.active.len() + self.compactions.len();
                    if active > 0 {
                        return Ok(DesktopReply::ShutdownBusy {
                            active_tasks: active as u32,
                        });
                    }
                }
                self.drain().map_err(unavailable)?;
                self.owner.history.checkpoint_wal().map_err(unavailable)?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::GetBudgetSummary { session_id } => {
                let summary = self.budget_summary(session_id.as_deref(), cancelled)?;
                Ok(DesktopReply::BudgetSummary {
                    session_id,
                    summary,
                })
            }
            DesktopCommand::ReadUsageTotals { session_id } => {
                self.usage_totals(session_id, cancelled)
            }
            DesktopCommand::ReadUsage {
                session_id,
                before_sequence,
                limit,
            } => {
                self.chat_id(&session_id)?;
                if !(1..=32).contains(&limit) {
                    return Err(rejected("账单每页应为 1 至 32 条"));
                }
                if let Some(sequence) = before_sequence
                    && !db
                        .has_usage_sequence(&session_id, sequence.0)
                        .map_err(unavailable)?
                {
                    return Err(rejected("账单游标无效"));
                }
                let rows = db
                    .usage_page(
                        UsageScope::Session(&session_id),
                        before_sequence.map(|s| s.0),
                        limit + 1,
                    )
                    .map_err(unavailable)?;
                let next_before_sequence = rows
                    .get(limit as usize)
                    .map(|_| WireU64(rows[limit as usize - 1].sequence));
                let records = rows
                    .into_iter()
                    .take(limit as usize)
                    .map(|row| UsageEntry {
                        sequence: WireU64(row.sequence),
                        turn_no: row.turn_no,
                        usage: row.usage,
                        prefix_changes: row.prefix_changes,
                    })
                    .collect();
                Ok(DesktopReply::UsagePage {
                    session_id,
                    records,
                    next_before_sequence,
                })
            }
            DesktopCommand::ReadTerminal {
                session_id,
                turn_id,
                after,
            } => {
                self.chat_id(&session_id)?;
                let Some((_, _, terminal)) = self
                    .terminals
                    .iter()
                    .find(|(s, t, _)| *s == session_id && *t == turn_id)
                else {
                    return Ok(DesktopReply::NoTerminal {});
                };
                // Read producer state first. Once no longer busy, both output
                // pipes have been joined and the final byte count is stable.
                let running = self
                    .active
                    .get(&session_id)
                    .map_or(Ok(false), SessionBackend::busy)
                    .map_err(unavailable)?;
                let frame = if running {
                    terminal.lines(after.0)
                } else {
                    terminal.final_lines(after.0)
                }
                .map_err(|_| rejected("终端游标无效"))?;
                Ok(DesktopReply::TerminalPage {
                    published: Some(WireU64(frame.published)),
                    more: running || frame.next < frame.published,
                    text: String::from_utf8(frame.bytes).map_err(unavailable)?,
                    next: flint_protocol::WireU64(frame.next),
                    dropped: flint_protocol::WireU64(frame.dropped),
                })
            }
            DesktopCommand::ReadArtifact {
                session_id,
                turn_id,
                call_id,
                offset,
            } => self.read_artifact(&session_id, &turn_id, &call_id, offset),
            DesktopCommand::Changes { session_id, before } => {
                let id = self.chat_id(&session_id)?;
                let (rows, next_before) = db.changes(&session_id, before).map_err(unavailable)?;
                let mut worktrees = Vec::new();
                let mut files = Vec::with_capacity(rows.len());
                for row in rows {
                    if let Some(record) = row.worktree {
                        // Revalidate the newest binding on each page when
                        // opening, refreshing or reconnecting. Never run an
                        // unbounded number of Git commands for history.
                        let verified = worktrees.is_empty().then(|| {
                            matches!(self.workspace_root(id), Ok(Some(root))
                                if crate::Worktree::reopen_desktop(
                                    &root, &self.owner.store, &session_id, &row.turn_id, &record
                                ).is_ok())
                        });
                        worktrees.push(turn_worktree(row.turn_id.to_owned(), record, verified)?);
                    }
                    files.push(flint_protocol::FileChange {
                        turn_id: row.turn_id,
                        number: row.number,
                        path: row.path,
                        diff: crate::history::artifact(row.diff),
                        undone: row.undone,
                        can_redo: row.can_redo.then_some(true),
                    });
                }
                Ok(DesktopReply::Changes {
                    files,
                    next_before,
                    worktrees: Some(worktrees),
                })
            }
            DesktopCommand::ListSessionSnapshots { session_id } => self.snapshots(&session_id),
            DesktopCommand::PreviewSnapshotDiff {
                session_id,
                snapshot_id,
            } => self.snapshot(&session_id, &snapshot_id, false, cancelled),
            DesktopCommand::RestoreSnapshot {
                session_id,
                snapshot_id,
            } => self.snapshot(&session_id, &snapshot_id, true, cancelled),
            DesktopCommand::CheckWorktree {
                session_id,
                turn_id,
            } => self.check_worktree(session_id, turn_id, cancelled),
            DesktopCommand::Undo {
                session_id,
                turn_id,
            } => {
                self.turn_tools(&session_id, &turn_id, true)?
                    .undo_turn(&session_id, &turn_id)
                    .map_err(|err| match err {
                        flint_core::NativeToolError::TargetChanged => {
                            rejected("文件已被其他操作修改，无法安全撤销")
                        }
                        flint_core::NativeToolError::History(
                            flint_storage::HistoryError::Invalid(_),
                        ) => rejected("该轮次没有可安全撤销的变更"),
                        _ => rejected("撤销未完成，请检查文件占用或快照状态后重试"),
                    })?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::Redo {
                session_id,
                turn_id,
            } => {
                self.turn_tools(&session_id, &turn_id, true)?
                    .redo_turn(&session_id, &turn_id)
                    .map_err(|err| match err {
                        flint_core::NativeToolError::TargetChanged => {
                            rejected("文件在撤销后被修改，无法安全恢复")
                        }
                        flint_core::NativeToolError::History(
                            flint_storage::HistoryError::Invalid(_),
                        ) => rejected("该轮次没有可安全恢复的撤销记录"),
                        _ => rejected("恢复未完成，请检查文件占用或快照状态后重试"),
                    })?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::CompactContext { session_id } => self.compact_context(session_id),
            DesktopCommand::CompactionStatus { session_id } => {
                self.chat_id(&session_id)?;
                self.compactions.status(&session_id)
            }
            DesktopCommand::TrimTools { session_id } => {
                self.chat_id(&session_id)?;
                let count = self
                    .active
                    .get(&session_id)
                    .map_or(Ok(0), SessionBackend::trim_tools)
                    .map_err(unavailable)?;
                Ok(DesktopReply::Trimmed { count })
            }
            DesktopCommand::SearchHistory {
                query,
                workspace_id,
                limit,
            } => {
                let clean = export::redactor(db)?;
                let results = db
                    .search_history_guarded(&query, workspace_id, limit, |text| clean(text) != text)
                    .map_err(|e| match e {
                        flint_storage::HistoryError::Invalid(_) => {
                            rejected("请输入有效搜索词，最多 256 字节，每次返回 1 至 100 条结果")
                        }
                        other => unavailable(other),
                    })?;
                Ok(DesktopReply::SearchResults { results })
            }
            DesktopCommand::SearchSessions {
                query,
                workspace_id,
                tag,
                pinned_only,
                limit,
            } => {
                let clean = export::redactor(db)?;
                let results = db
                    .search_sessions_guarded(
                        &query,
                        workspace_id,
                        tag.as_deref(),
                        pinned_only,
                        limit,
                        |text| clean(text) != text,
                    )
                    .map_err(|e| match e {
                        flint_storage::HistoryError::Invalid(_) => rejected(
                            "请输入有效搜索词或标签，最多 256 字节，每次返回 1 至 100 条结果",
                        ),
                        other => unavailable(other),
                    })?;
                Ok(DesktopReply::SessionSearchResults { results })
            }
            DesktopCommand::SetSessionTags { session_id, tags } => {
                self.chat_id(&session_id)?;
                let clean = (!tags.is_empty())
                    .then(|| export::redactor(db))
                    .transpose()?;
                db.set_session_tags_guarded(&session_id, &tags, |tag| {
                    clean.as_ref().is_some_and(|clean| clean(tag) != tag)
                })
                .map_err(|e| match e {
                    flint_storage::HistoryError::Invalid(_) => rejected(
                        "标签不能为空或包含敏感内容和控制字符，最多 8 个，每个最多 24 个字符",
                    ),
                    other => unavailable(other),
                })?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::ListSessionTags { workspace_id } => {
                let clean = export::redactor(db)?;
                let mut tags = db.list_all_tags(workspace_id).map_err(unavailable)?;
                tags.retain(|tag| clean(tag) == *tag);
                Ok(DesktopReply::SessionTags { tags })
            }
            DesktopCommand::RenameSession { session_id, title } => {
                db.rename_session(self.chat_id(&session_id)?, &title)
                    .map_err(|_| rejected("标题不能为空、包含控制字符或超过 128 字节"))?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::PinSession { session_id, pinned } => {
                db.pin_session(self.chat_id(&session_id)?, pinned)
                    .map_err(unavailable)?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::ArchiveSession {
                session_id,
                archived,
            } => {
                db.archive_session(self.chat_id(&session_id)?, archived)
                    .map_err(unavailable)?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::DeleteSession { session_id } => {
                let id = self.idle_chat(&session_id)?;
                self.page_blob = None;
                self.owner
                    .history
                    .delete_session(id)
                    .map_err(|error| match error {
                        flint_storage::HistoryError::Invalid("session requires resolution") => {
                            rejected("请先处理此会话的任务、审批或未确认的文件操作")
                        }
                        _ => unavailable(error),
                    })?;
                self.uploads.remove(&session_id, None, None);
                self.terminals.retain(|(s, _, _)| *s != session_id);
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::RenameWorkspace {
                workspace_id,
                alias,
            } => {
                workspace::rename(db, workspace_id, alias.as_deref())?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::RemoveWorkspace { workspace_id } => {
                self.reap()?;
                let db = &self.owner.history;
                for session in self.active.keys() {
                    if db
                        .chat_workspace(self.chat_id(session)?)
                        .map_err(unavailable)?
                        == Some(workspace_id)
                    {
                        return Err(rejected("请先结束此工作区的任务"));
                    }
                }
                db.remove_workspace(workspace_id)
                    .map_err(|_| rejected("无法解绑工作区"))?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::ExportSession { session_id, format } => {
                self.export_session(session_id, format, None, false, cancelled)
            }
            DesktopCommand::ContinueExport {
                session_id,
                format,
                after,
                through,
            } => self.export_session(session_id, format, Some((after, through)), false, cancelled),
            DesktopCommand::Sessions { before, archived } => {
                let (mut sessions, next_before) = db
                    .chat_sessions_in(before, archived.unwrap_or(false))
                    .map_err(unavailable)?;
                if sessions
                    .iter()
                    .any(|s| s.tags.as_ref().is_some_and(|tags| !tags.is_empty()))
                {
                    // An unavailable provider key must not lock the user out
                    // of the catalog or expose unchecked tag text.
                    let clean = export::redactor(db).ok();
                    for tags in sessions.iter_mut().filter_map(|s| s.tags.as_mut()) {
                        tags.retain(|tag| clean.as_ref().is_some_and(|clean| clean(tag) == *tag));
                    }
                }
                let workspaces = db
                    .desktop_workspaces(cli_capabilities)
                    .map_err(unavailable)?;
                Ok(DesktopReply::Sessions {
                    sessions,
                    next_before,
                    settings: db.desktop_settings().map_err(unavailable)?,
                    workspaces: Some(workspaces),
                })
            }
            DesktopCommand::AddWorkspace { root_path } => {
                let root = workspace::canonical(Path::new(&root_path))?;
                mcp::check_project(db, &root)?;
                if crate::worktree::overlaps_pool(&self.owner.store, &root) {
                    return Err(rejected("项目不能与任务工作树目录重叠"));
                }
                Ok(DesktopReply::WorkspaceAdded {
                    workspace: workspace::add(db, &root_path)?,
                })
            }
            DesktopCommand::GitSwitchBranch { .. }
            | DesktopCommand::PruneStaleWorktrees {
                dry_run: Some(false),
                ..
            }
            | DesktopCommand::WorktreeCommit { .. }
            | DesktopCommand::MergeWorktreeBack { .. }
            | DesktopCommand::WorktreeMerge { .. }
            | DesktopCommand::WorktreeDiscard { .. }
            | DesktopCommand::GitPush { .. } => self.propose_git(command, connection, &cancelled),
            DesktopCommand::ResolveGit {
                request_id,
                approved,
            } => self.resolve_git(&request_id, approved, connection, &cancelled),
            DesktopCommand::GitBranches { workspace_id }
            | DesktopCommand::GitRemotes { workspace_id } => {
                let root = self.git_root(workspace_id)?;
                if matches!(command, DesktopCommand::GitBranches { .. }) {
                    crate::worktree::branches(&root)
                } else {
                    crate::worktree::remotes(&root)
                }
                .map_err(|_| rejected("无法安全读取 Git 项目信息，请检查仓库配置与输出大小"))
            }
            DesktopCommand::WorktreeSummary {
                session_id,
                turn_id,
            } => {
                let tree = self.task_tree(&session_id, &turn_id)?;
                crate::worktree::summary(&tree, session_id, turn_id)
                    .map_err(|_| rejected("工作树摘要不可用，请检查身份、基准与变更规模"))
            }
            DesktopCommand::ListWorkspaceFiles {
                workspace_id,
                query,
                limit,
            } => workbench::files(&self.git_root(workspace_id)?, &query, limit),
            DesktopCommand::ListSkills { workspace_id } => {
                let root = workspace_id.map(|id| self.git_root(id)).transpose()?;
                workbench::list_skills(root.as_deref(), &self.owner.store)
            }
            DesktopCommand::GetSessionGoal { chat_id } => {
                let goal = db
                    .session_goal(self.chat_id(&chat_id)?)
                    .map_err(workbench::goal_error)?;
                workbench::goal_reply(chat_id, goal)
            }
            DesktopCommand::SetSessionGoal { chat_id, goal } => {
                let id = self.chat_id(&chat_id)?;
                let record = goal.as_ref().map(workbench::goal_record).transpose()?;
                db.set_session_goal(id, record.as_ref())
                    .map_err(unavailable)?;
                Ok(DesktopReply::SessionGoal { chat_id, goal })
            }
            DesktopCommand::ToggleGoalCriterion {
                chat_id,
                criterion_id,
                done,
            } => {
                let goal = db
                    .toggle_goal_criterion(self.chat_id(&chat_id)?, &criterion_id, done)
                    .map_err(|_| rejected("无法更新验收项，请重新打开会话再试"))?;
                workbench::goal_reply(chat_id, goal)
            }
            DesktopCommand::ListWorkspaceWorktrees {
                workspace_id,
                after,
            } => self.list_worktrees(workspace_id, after, &cancelled),
            DesktopCommand::WorktreeFileDiff {
                workspace_id,
                session_id,
                turn_id,
                target_branch,
                target_head,
                source_head,
                path,
            } => self.preflight_worktree(
                workspace_id,
                session_id,
                turn_id,
                Some(target_branch),
                Some((path, source_head, target_head)),
                &cancelled,
            ),
            DesktopCommand::PreflightMergeWorktree {
                workspace_id,
                session_id,
                turn_id,
                target_branch,
            } => self.preflight_worktree(
                workspace_id,
                session_id,
                turn_id,
                target_branch,
                None,
                &cancelled,
            ),
            DesktopCommand::PruneStaleWorktrees {
                workspace_id,
                branch,
                after,
                ..
            } => self.prune_preview(workspace_id, branch, after, &cancelled),
            DesktopCommand::WorkspaceStatus { workspace_id } => {
                let root = workspace::root(db, workspace_id)?;
                Ok(DesktopReply::WorkspaceStatus {
                    branch: crate::worktree::current_branch(&root),
                    direct: crate::worktree::git_marker(&root).ok().map(|git| !git),
                })
            }
            DesktopCommand::ListWorkspaceMemories { workspace_id } => {
                memory::list(db, workspace_id)
            }
            DesktopCommand::UpsertWorkspaceMemory {
                workspace_id,
                id,
                memory,
            } => memory::save(db, workspace_id, id, memory),
            DesktopCommand::DeleteWorkspaceMemory { workspace_id, id } => {
                memory::delete(db, workspace_id, id)
            }
            DesktopCommand::GetWorkspaceRuntimeEnv { workspace_id } => {
                workspace::root(db, workspace_id)?;
                let env = db
                    .workspace_runtime_env(workspace_id)
                    .map_err(unavailable)?;
                flint_core::validate_workspace_runtime_env(&env)
                    .map_err(|_| rejected("工作区运行环境配置无效"))?;
                Ok(DesktopReply::WorkspaceRuntimeEnv { workspace_id, env })
            }
            DesktopCommand::SetWorkspaceRuntimeEnv { workspace_id, env } => {
                let root = workspace::root(db, workspace_id)?;
                flint_core::validate_workspace_runtime_env(&env)
                    .map_err(|_| rejected("发行版名或 Docker 镜像名无效"))?;
                flint_core::validate_workspace_runtime_path(&env, dunce::simplified(&root))
                    .map_err(|_| rejected("当前工作区路径不支持所选运行环境"))?;
                // A custom socket can also live directly in an otherwise ordinary
                // workspace. Inspect the entry without following a symlink.
                if matches!(env, flint_protocol::WorkspaceRuntimeEnv::Docker { .. })
                    && !matches!(
                        std::fs::symlink_metadata(root.join("docker.sock")),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound
                    )
                {
                    return Err(rejected(
                        "无法确认工作区内没有 Docker 控制接口，请检查 docker.sock 和目录权限",
                    ));
                }
                db.set_workspace_runtime_env(workspace_id, &env)
                    .map_err(unavailable)?;
                Ok(DesktopReply::WorkspaceRuntimeEnv { workspace_id, env })
            }
            DesktopCommand::CreateWorktreeSession {
                workspace_id,
                base_branch,
            } => self.create_worktree_session(workspace_id, base_branch, &cancelled),
            DesktopCommand::Create { workspace_id } => {
                if let Some(id) = workspace_id {
                    workspace::root(db, id)?;
                }
                Ok(DesktopReply::Created {
                    session: db.create_chat_in(workspace_id).map_err(unavailable)?,
                })
            }
            DesktopCommand::ProbeCliEngines {} => engines::probe(&self.owner, cancelled),
            DesktopCommand::SaveCliEngineProfile { profile } => engines::save(&self.owner, profile),
            DesktopCommand::RemoveCliEngineProfile { id } => {
                db.remove_cli_engine(&id).map_err(unavailable)?;
                Ok(DesktopReply::Settings {
                    settings: db.desktop_settings().map_err(unavailable)?,
                })
            }
            DesktopCommand::SelectSessionCliEngine {
                session_id,
                profile_id,
            } => {
                let id = self.idle_chat(&session_id)?;
                self.owner
                    .history
                    .select_chat_cli_engine(id, profile_id.as_deref())
                    .map_err(|_| rejected("所选 CLI 已停用或删除"))?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::SelectCli { session_id } => {
                let id = self.idle_chat(&session_id)?;
                self.workspace_root(id)?
                    .ok_or_else(|| rejected("只读 CLI 需要已登记的项目"))?;
                self.owner
                    .history
                    .select_cli(id)
                    .map_err(|_| rejected("此项目没有已登记的只读 CLI"))?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::SelectPlanner {
                session_id,
                enabled,
            } => {
                let id = self.idle_chat(&session_id)?;
                let db = &self.owner.history;
                if enabled {
                    let settings = db.desktop_settings().map_err(unavailable)?;
                    validate_target(&settings, settings.routing.target(ModelRole::Planner))?;
                }
                db.select_chat_planner(id, enabled).map_err(unavailable)?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::SelectModel { session_id, model } => {
                let id = self.idle_chat(&session_id)?;
                let db = &self.owner.history;
                if let Some(choice) = &model {
                    resolve(&db.desktop_settings().map_err(unavailable)?, choice)?;
                }
                db.select_chat_model(id, model.as_ref())
                    .map_err(unavailable)?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::SelectMode { session_id, mode } => {
                let id = self.idle_chat(&session_id)?;
                let db = &self.owner.history;
                if mode != AgentMode::Ask && db.chat_workspace(id).map_err(unavailable)?.is_none() {
                    return Err(rejected("此模式需要绑定工作区"));
                }
                // Keep legacy Ask and Plan sessions locked to their original policy.
                if let Some(previous) = db.chat_mode(id).map_err(unavailable)?
                    && previous != mode
                    && !matches!(
                        (previous, mode),
                        (AgentMode::SandboxAuto, AgentMode::FullAuto)
                            | (AgentMode::FullAuto, AgentMode::SandboxAuto)
                    )
                {
                    return Err(rejected("此会话的权限模式不支持切换"));
                }
                db.select_mode(id, mode).map_err(unavailable)?;
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::Control {
                session_id,
                command,
            } => {
                let backend = self
                    .active
                    .get(&session_id)
                    .ok_or_else(|| rejected("当前会话没有正在执行的任务"))?;
                self.runtime.block_on(backend.control(command))?;
                Ok(DesktopReply::Accepted {})
            }
            send @ (DesktopCommand::Send { .. }
            | DesktopCommand::SendCli { .. }
            | DesktopCommand::SendWithImages { .. }) => {
                let (session_id, turn_id, prompt, mode, role, cli, images) = match send {
                    DesktopCommand::SendWithImages {
                        session_id,
                        turn_id,
                        prompt,
                        mode,
                        role,
                        image_ids,
                    } => (
                        session_id,
                        turn_id,
                        prompt,
                        mode,
                        role,
                        false,
                        Some(image_ids),
                    ),
                    DesktopCommand::Send {
                        session_id,
                        turn_id,
                        prompt,
                        mode,
                        role,
                    } => (session_id, turn_id, prompt, mode, role, false, None),
                    DesktopCommand::SendCli {
                        session_id,
                        turn_id,
                        prompt,
                    } => (
                        session_id,
                        turn_id,
                        prompt,
                        None,
                        ModelRole::Executor,
                        true,
                        None,
                    ),
                    _ => return Err(rejected("无效发送指令")),
                };
                let id = self.chat_id(&session_id)?;
                self.reap()?;
                if self.active.contains_key(&session_id) {
                    return Err(rejected("当前会话正在生成"));
                }
                if self.compactions.running(&session_id) {
                    return Err(rejected("正在压缩上下文，请稍后再试"));
                }
                if self.active.len() + self.compactions.len() >= MAX_ACTIVE {
                    return Err(rejected("已有 4 个会话正在生成，请稍后再试"));
                }
                let db = &self.owner.history;
                let persisted = db.chat_mode(id).map_err(unavailable)?;
                if mode.is_some() && persisted.is_some() && mode != persisted {
                    return Err(rejected("会话权限已变化，请刷新后重试"));
                }
                let root = self.workspace_root(id)?;
                if db.chat_uses_cli(id).map_err(unavailable)? != cli {
                    return Err(rejected("会话引擎已变化，请刷新后重试"));
                }
                // This is the turn's permission ceiling. A planner delegates
                // within it and never receives editing authority itself.
                let policy = if cli || root.is_none() || role == ModelRole::Summarizer {
                    AgentMode::Ask
                } else {
                    persisted.or(mode).unwrap_or(AgentMode::SandboxAuto)
                };
                let config =
                    if cli && let Some(profile) = db.chat_cli_engine(id).map_err(unavailable)? {
                        let Profile { profile, digest } = engines::driver(&self.owner, &profile)?;
                        Engine::Profile { profile, digest }
                    } else if cli {
                        let workspace = db
                            .chat_workspace(id)
                            .map_err(unavailable)?
                            .ok_or_else(|| rejected("未绑定项目"))?;
                        let (directory, digest) = db
                            .cli(workspace)
                            .map_err(unavailable)?
                            .ok_or_else(|| rejected("未登记只读 CLI"))?;
                        Engine::Cli {
                            directory: directory.into(),
                            digest,
                            kind: db.cli_adapter(workspace).map_err(unavailable)?,
                        }
                    } else {
                        let mut routes = routes(&self.owner, &self.mcp_permits, id, role, policy)?;
                        if let Some(ids) = images {
                            if matches!(routes.primary, Route::Local { .. }) {
                                return Err(rejected("本地 CLI 暂不支持图片，请选择 API 模型"));
                            }
                            routes.images = self.uploads.load(&session_id, &turn_id, &ids)?;
                        }
                        Engine::Byok(Box::new(routes))
                    };
                let (capture, terminal) = flint_cli_host::terminal();
                let backend = self
                    .runtime
                    .block_on(SessionBackend::open_chat(
                        &self.owner,
                        &session_id,
                        config,
                        root,
                        capture,
                    ))
                    .map_err(unavailable)?;
                let task = StartTask {
                    session_id: session_id.clone(),
                    task_id: turn_id.clone(),
                    turn_id: turn_id.clone(),
                    mode: policy,
                    prompt,
                };
                // Journal readers have independent cursors. A lost reply cannot
                // cause a second dispatch with the same turn identity.
                match self.runtime.block_on(backend.start(task)) {
                    Ok(reader) => drop(reader),
                    Err(error) => {
                        self.runtime
                            .block_on(backend.shutdown())
                            .map_err(unavailable)?;
                        return Err(error);
                    }
                }
                self.uploads.remove(&session_id, Some(&turn_id), None);
                self.terminals.retain(|(id, _, _)| *id != session_id);
                // Keep at most four captures total, including finished turns.
                // Never evict a live sibling when a different session starts.
                if self.terminals.len() >= MAX_ACTIVE
                    && let Some(i) = self
                        .terminals
                        .iter()
                        .position(|(s, _, _)| !self.active.contains_key(s))
                {
                    self.terminals.remove(i);
                }
                self.terminals
                    .push_back((session_id.clone(), turn_id, terminal));
                self.active.insert(session_id, backend);
                Ok(DesktopReply::Accepted {})
            }
            DesktopCommand::Cancel {
                session_id,
                task_id,
            } => {
                let backend = self
                    .active
                    .get(&session_id)
                    .ok_or_else(|| rejected("当前会话没有正在生成的回复"))?;
                self.runtime
                    .block_on(backend.control(BackendControl::Cancel { task_id }))?;
                Ok(DesktopReply::Accepted {})
            }
            other => self.update(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn budget_does_not_publish_a_cancelled_empty_read() -> crate::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        let query = DesktopCommand::GetBudgetSummary { session_id: None };
        assert!(desktop.execute(query, || true).is_err());
        assert!(desktop.last_budget.is_none());
        desktop.shutdown()
    }

    #[test]
    fn budget_refreshes_a_commit_during_the_scan_and_preserves_decimal_carry()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        desktop.owner.history.create_chat()?;
        let tx = desktop.owner.history.begin()?;
        tx.add_turn("chat-1", 1, "q", "a")?;
        for (id, amount) in [
            ("a", "0.0000004999999999999999999999"),
            ("b", "0.0000000000000000000000000001"),
        ] {
            let usage = serde_json::from_value(serde_json::json!({
                "request_id":id,"provider":"local","model":"m","role":"Executor",
                "confidence":"Reported","cost":{"confidence":"Estimated","source":"test",
                    "price_version":"1","currency":"USD","display_currency":"USD",
                    "exchange_rate":"1","multiplier":"1","original_cost":amount,"display_cost":amount}
            }))?;
            tx.upsert_usage("chat-1", "t", 1, &usage)?;
        }
        tx.commit()?;
        let writer = rusqlite::Connection::open(temp.path().join("history.sqlite3"))?;
        let query = || DesktopCommand::GetBudgetSummary {
            session_id: Some("chat-1".into()),
        };
        // The second poll always occurs with the WAL read cursor open.
        let polls = Cell::new(0);
        let reply = desktop.execute(query(), || {
            polls.set(polls.get() + 1);
            if polls.get() == 2 {
                writer.execute(
                    "UPDATE usage_snapshots SET snapshot_json=json_set(snapshot_json,
                        '$.cost.display_cost','1.0000004999999999999999999999') WHERE request_id='a'",
                    [],
                ).expect("concurrent commit");
            }
            false
        });
        let Ok(DesktopReply::BudgetSummary { summary, .. }) = reply else {
            panic!("expected budget")
        };
        assert_eq!(summary.session_usd_micros, WireU64(1_000_001));
        assert!(!summary.session_has_unknown_cost);
        for _ in 0..2 {
            let Ok(DesktopReply::BudgetSummary { summary: hit, .. }) =
                desktop.execute(query(), || false)
            else {
                panic!("expected budget")
            };
            assert_eq!(hit, summary);
        }
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn budget_rechecks_local_writes_day_changes_and_session_access()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use flint_protocol::{BudgetConfig, Usage};
        use flint_storage::AskOutcome;
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        for project in ["first", "second"] {
            let db = &desktop.owner.history;
            let workspace = db.add_workspace(project, project)?;
            db.create_chat_in(Some(workspace.workspace_id))?;
        }
        let query = |id: &str| DesktopCommand::GetBudgetSummary {
            session_id: Some(id.into()),
        };
        let read = |desktop: &mut Desktop, id| {
            let Ok(DesktopReply::BudgetSummary { summary, .. }) =
                desktop.execute(query(id), || false)
            else {
                panic!("unexpected budget reply")
            };
            summary
        };
        let empty = read(&mut desktop, "chat-1");
        let mut usage: Usage = serde_json::from_value(serde_json::json!({
            "request_id":"first","provider":"local","model":"m","role":"Executor","confidence":"Unknown"
        }))?;
        let now = crate::now_ms()?;
        desktop
            .owner
            .history
            .start_ask("chat-1", "t", 1, "q", &usage, now)?
            .finish(AskOutcome::Failed, now)?;
        assert!(desktop.execute(query("chat-1"), || true).is_err());
        let failed = read(&mut desktop, "chat-1");
        assert!(failed.session_has_unknown_cost && failed.daily_has_unknown_cost);
        let last = desktop.last_budget.as_mut().expect("cached");
        last.revision.2 -= 86400;
        last.summary = empty;
        assert_eq!(read(&mut desktop, "chat-1"), failed);

        usage.request_id = "second".into();
        let mut task = desktop
            .owner
            .history
            .start_ask("chat-2", "t2", 1, "q", &usage, now)?;
        let mut reported = usage.clone();
        reported.cost = Some(serde_json::from_value(serde_json::json!({
            "confidence":"Estimated","source":"test","price_version":"1",
            "currency":"USD","display_currency":"USD","exchange_rate":"1","multiplier":"1",
            "original_cost":"0.05","display_cost":"0.05"
        }))?);
        task.record_usage(&reported)?;
        task.finish(AskOutcome::Cancelled, now)?;
        let first = read(&mut desktop, "chat-1");
        assert_eq!(first.daily_usd_micros, WireU64(50_000));
        assert_eq!(first.session_usd_micros, WireU64(0));
        let second = read(&mut desktop, "chat-2");
        assert_eq!(second.session_usd_micros, WireU64(50_000));
        assert!(second.daily_has_unknown_cost && !second.session_has_unknown_cost);
        let budget = BudgetConfig {
            daily_budget_usd_micros: Some(40_000),
            ..BudgetConfig::default()
        };
        let prior = desktop.last_budget.as_ref().expect("cached").revision;
        assert!(
            desktop
                .execute(DesktopCommand::SetBudgetConfig { budget }, || false)
                .is_ok()
        );
        assert_eq!(read(&mut desktop, "chat-2"), second);
        assert_ne!(
            desktop.last_budget.as_ref().expect("refreshed").revision,
            prior
        );
        desktop.owner.history.delete_session(1)?;
        assert!(matches!(
            desktop.execute(query("chat-1"), || false),
            Err(BackendError::Rejected { .. })
        ));
        assert_eq!(
            read(&mut desktop, "chat-2"),
            BudgetSummary {
                daily_has_unknown_cost: false,
                ..second
            }
        );
        desktop.owner.history.delete_session(2)?;
        assert_eq!(desktop.budget_summary(None, || false), Ok(empty));
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn session_previews_hide_text_if_provider_keys_cannot_be_checked() -> crate::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        let db = &mut desktop.owner.history;
        assert_eq!(session_mask(db)("ordinary".into()), "ordinary");
        let mut settings = db.desktop_settings()?;
        settings.providers.push(ProviderConfig {
            id: "fixture".into(),
            name: "fixture".into(),
            enabled: false,
            format: ByokFormat::OpenAiCompatible,
            base_url: String::new(),
        });
        // No corresponding record, so the test never needs a system keyring.
        db.save_desktop_settings(&settings, None)?;
        assert_eq!(session_mask(db)("unchecked".into()), "[redacted]");
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn reporting_does_not_revoke_disconnected_approvals() -> crate::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        desktop.owner.history.create_chat_in(None)?;
        let connection = std::sync::Arc::new(());
        let server = flint_protocol::McpServer {
            id: "local".into(),
            workspace_id: None,
            program: String::new(),
            arguments: vec![],
            endpoint: Some("http://[::1]:80/sse".into()),
            read_only: true,
        };
        let DesktopReply::McpApproval { request_id, .. } = desktop
            .propose_mcp(server, std::sync::Arc::downgrade(&connection), &|| false)
            .expect("pending approval")
        else {
            panic!("expected approval")
        };
        drop(connection);
        for command in [
            DesktopCommand::ServerInfo {},
            DesktopCommand::ReadUsageTotals {
                session_id: "chat-1".into(),
            },
            DesktopCommand::ExportSession {
                session_id: "chat-1".into(),
                format: flint_protocol::ExportFormat::Json,
            },
        ] {
            desktop.execute(command, || false).expect("read-only query");
            assert!(
                desktop
                    .owner
                    .history
                    .permission_revocation(&request_id)?
                    .is_none()
            );
        }
        desktop.expire_mcp().expect("regular maintenance");
        assert!(
            desktop
                .owner
                .history
                .permission_revocation(&request_id)?
                .is_some()
        );
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn read_terminal_drains_every_retained_line_and_flushes_the_final_publication()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        desktop.owner.history.create_chat_in(None)?;
        let (capture, terminal) = flint_cli_host::terminal();
        for n in 0..100_000 {
            capture.line(&format!("row-{n:06} 中文日志 {}", "x".repeat(80)))?;
        }
        let end = terminal.end()?;
        // A live reader just sampled the previous publication. The task
        // finishes before the next 33 ms tick, with one last diagnostic.
        let last = "final 中文\n";
        let _live = terminal.lines(end)?;
        capture.line(last.trim_end())?;
        drop(capture);
        desktop
            .terminals
            .push_back(("chat-1".into(), "flood".into(), terminal));
        let read = |after| DesktopCommand::ReadTerminal {
            session_id: "chat-1".into(),
            turn_id: "flood".into(),
            after: WireU64(after),
        };
        let DesktopReply::TerminalPage { text, more, .. } =
            desktop.execute(read(end), || false).expect("final page")
        else {
            panic!("expected terminal page")
        };
        assert_eq!(text, last, "final diagnostic delayed by the live throttle");
        assert!(!more);
        let start = Instant::now();
        let mut offset = 0;
        let mut bytes = 0;
        let mut pages = 0;
        loop {
            let DesktopReply::TerminalPage {
                text,
                more,
                next,
                dropped,
                published,
            } = desktop.execute(read(offset), || false).expect("backlog")
            else {
                panic!("missing page")
            };
            assert_eq!(dropped.0 > 0, offset == 0);
            assert_eq!(published, Some(WireU64(end + last.len() as u64)));
            assert_eq!(next.0, offset + dropped.0 + text.len() as u64);
            assert!(text.ends_with('\n') && text.len() <= 16 * 1024);
            assert!(text.lines().count() <= 512);
            offset = next.0;
            pages += 1;
            bytes += text.len();
            if !more {
                assert!(text.ends_with(last));
                break;
            }
        }
        eprintln!(
            "ReadTerminal rows=100000 pages={pages} bytes={bytes} drain_us={}",
            start.elapsed().as_micros()
        );
        assert_eq!(offset, end + last.len() as u64);
        assert!(
            (flint_cli_host::RETAINED_BYTES - 105..=flint_cli_host::RETAINED_BYTES)
                .contains(&bytes)
        );
        assert!(desktop.execute(read(offset + 1), || false).is_err());
        desktop.shutdown()?;
        Ok(())
    }

    #[test]
    fn output_limit_reserves_thinking_and_rejects_unusable_windows() {
        assert_eq!(output_limit(None, 0), Ok(16_384));
        assert_eq!(output_limit(Some(8192), 0), Ok(4096));
        let thinking = flint_core::thinking_budget(flint_protocol::ReasoningEffort::XHigh);
        assert_eq!(output_limit(Some(1_000_000), thinking), Ok(24_576));
        assert!(output_limit(Some(thinking + 1), thinking).is_err());
        assert_eq!(output_limit(Some(thinking + 2), thinking), Ok(thinking + 1));
    }

    #[test]
    fn session_totals_abort_mid_scan_and_never_return_partial_charges()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let mut desktop = Desktop::open(temp.path())?;
        let db = &mut desktop.owner.history;
        db.create_chat_in(None)?;
        let tx = db.begin()?;
        tx.add_turn("chat-1", 1, "q", "a")?;
        for n in 1..=3 {
            let usage = serde_json::from_value(serde_json::json!({
                "request_id":format!("r-{n}"),"provider":"p","model":"m","role":"Executor",
                "confidence":"Reported","input_tokens":10
            }))?;
            tx.upsert_usage("chat-1", "task", 1, &usage)?;
        }
        tx.commit()?;
        let query = || DesktopCommand::ReadUsageTotals {
            session_id: "chat-1".into(),
        };
        let visits = Cell::new(0);
        let aborted = desktop.execute(query(), || {
            visits.set(visits.get() + 1);
            visits.get() == 2
        });
        assert!(matches!(aborted, Err(BackendError::Unavailable { .. })));
        assert_eq!(visits.get(), 2);
        assert!(matches!(
            desktop.execute(query(), || false),
            Ok(DesktopReply::UsageTotals { totals, .. }) if totals.request_count == WireU64(3)
        ));

        let tx = desktop.owner.history.begin()?;
        let bad = serde_json::from_value(serde_json::json!({
            "request_id":"bad","provider":"p","model":"m","role":"Executor","confidence":"Reported",
            "cost":{"confidence":"Estimated","source":"legacy","price_version":"1",
                    "currency":"USD","display_currency":"CNY","exchange_rate":"7","multiplier":"1",
                    "original_cost":"1","display_cost":"-7"}
        }))?;
        tx.upsert_usage("chat-1", "task", 1, &bad)?;
        tx.commit()?;
        assert!(matches!(
            desktop.execute(query(), || false),
            Err(BackendError::Unavailable { .. })
        ));
        desktop.shutdown()?;
        Ok(())
    }
}
