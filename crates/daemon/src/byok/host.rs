//! One trusted engine, one bound session, one execution
//! owner. The public backend trait never accepts a path, program or endpoint.
use super::Meter;
use crate::{ExecutionError, ExecutionWorker, Result, SessionHistory};
use flint_core::{
    ApiKey, ByokClient, CancellationToken, ChatMessage, ChatRequest, CostConversion, MessageRole,
    PriceBook, ProviderFormat,
};
use flint_protocol::{
    AgentBackend, AgentMode, BackendCapabilities, BackendControl, BackendError, BackendFuture,
    EngineKind, EventStream, ModelRole, SessionCursor, StartTask,
};
use flint_storage::{AskOutcome, HistoryError};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};

mod cli;
pub(crate) use cli::capabilities as cli_capabilities;
mod harness;
mod reader;
mod stream;
mod summary;
use reader::Reader;

/// Trusted bootstrap only. No wire deserialization or debug dump of this route.
pub struct AskConfig {
    pub format: ProviderFormat,
    pub endpoint: String,
    pub api_key: ApiKey,
    pub provider: String,
    pub model: String,
    pub role: ModelRole,
    pub system: Option<String>,
    pub reasoning_effort: Option<flint_protocol::ReasoningEffort>,
    pub max_tokens: u32,
    pub timeout: Duration,
    pub context_limit: Option<u32>,
    pub pricing: Option<AskPricing>,
}

pub struct AskPricing {
    pub book: PriceBook,
    pub conversion: CostConversion,
}

pub(crate) struct Profile {
    pub profile: flint_protocol::CliEngineProfile,
    pub digest: [u8; 32],
}

pub(crate) enum Route {
    Api(AskConfig),
    Local {
        driver: Profile,
        role: ModelRole,
        system: Option<String>,
    },
}

enum Prepared<'a> {
    Api(flint_core::PreparedStep<'a>),
    Local(&'a Profile, String),
}

impl Prepared<'_> {
    fn bytes(&self) -> usize {
        match self {
            Self::Api(step) => step.bytes(),
            Self::Local(_, prompt) => prompt.len(),
        }
    }
}

impl Route {
    fn prepare<'a>(
        &'a self,
        chat: &'a ChatRequest,
        tools: &flint_core::ToolConversation,
        rules: &[flint_core::PrefixEntry],
        allow_write: bool,
        keys: &[ApiKey],
    ) -> Result<Prepared<'a>> {
        Ok(match self {
            Self::Api(_) => Prepared::Api(chat.prepare_with_rules(tools, rules, allow_write)?),
            Self::Local { driver, .. } => {
                Prepared::Local(driver, cli::routed::prompt(chat, tools, keys)?)
            }
        })
    }

    fn role(&self) -> &ModelRole {
        match self {
            Self::Api(config) => &config.role,
            Self::Local { role, .. } => role,
        }
    }

    pub(crate) fn key(&self) -> Option<&ApiKey> {
        match self {
            Self::Api(config) => Some(&config.api_key),
            Self::Local { .. } => None,
        }
    }

    fn input_capacity(&self) -> usize {
        match self {
            Self::Api(config) => config.input_capacity(),
            Self::Local { .. } => 32 * 1024,
        }
    }

    fn brief_tokens(&self) -> u32 {
        match self {
            Self::Api(config) => config.brief_tokens(),
            Self::Local { .. } => 1024,
        }
    }

    fn meter(&self, chat: &ChatRequest, now: u64) -> Result<Meter<'_>> {
        match self {
            Self::Api(config) => config.meter(chat, now),
            Self::Local { .. } => Ok(Meter::prepare(chat, None, None)?),
        }
    }

    fn chat(&self, task: &StartTask) -> ChatRequest {
        match self {
            Self::Api(config) => config.chat(task),
            // Share the in-memory message and usage representation. Local
            // requests have neither an endpoint nor an HTTP credential.
            Self::Local {
                driver,
                role,
                system,
            } => ChatRequest {
                format: ProviderFormat::OpenAiCompatible,
                endpoint: String::new(),
                api_key: ApiKey::new(String::new()),
                request_id: format!(
                    "ask:{}:{}:{}",
                    task.session_id.len(),
                    task.session_id,
                    task.turn_id
                ),
                provider: "local-cli".into(),
                model: driver.profile.id.clone(),
                role: role.clone(),
                system: system.clone(),
                reasoning_effort: None,
                messages: vec![ChatMessage::new(MessageRole::User, &task.prompt)],
                max_tokens: flint_cli_host::ask::MAX_ANSWER as u32,
            },
        }
    }
}

/// Resolve all roles from one settings snapshot before admitting a turn.
pub(crate) struct TurnRoutes {
    pub chat_id: Option<u32>,
    pub mcp: crate::desktop::Registrations,
    pub rules: Vec<flint_core::PrefixEntry>,
    pub images: Vec<flint_storage::TurnImage>,
    pub primary: Route,
    pub summarizer: Option<Route>,
    pub executor: Option<Route>,
}

impl AskConfig {
    // Match the conservative byte estimate used by TurnBudget. Keep actual
    // provider usage and the advertised context limit untouched for billing.
    fn input_capacity(&self) -> usize {
        self.context_limit.map_or(128 * 1024, |limit| {
            (limit.saturating_sub(self.max_tokens) as usize)
                .min(flint_storage::History::MAX_CONTEXT_BYTES)
        })
    }

    fn brief_tokens(&self) -> u32 {
        let thinking = match self.format {
            ProviderFormat::Anthropic
            | ProviderFormat::Gemini
            | ProviderFormat::OpenAiResponses => {
                self.reasoning_effort.map_or(0, flint_core::thinking_budget)
            }
            ProviderFormat::OpenAiCompatible => 0,
        };
        self.max_tokens.min(1024 + thinking)
    }

    fn meter(&self, chat: &ChatRequest, now: u64) -> Result<Meter<'_>> {
        let terms = self.pricing.as_ref().and_then(|pricing| {
            pricing
                .book
                .select(&chat.provider, &chat.model, now)
                .map(|prices| (prices, &pricing.conversion))
        });
        Ok(Meter::prepare(chat, self.context_limit, terms)?)
    }

    fn chat(&self, task: &StartTask) -> ChatRequest {
        let session = &task.session_id;
        ChatRequest {
            format: self.format,
            endpoint: self.endpoint.clone(),
            api_key: self.api_key.clone(),
            request_id: format!("ask:{}:{session}:{}", session.len(), task.turn_id),
            provider: self.provider.clone(),
            model: self.model.clone(),
            role: self.role.clone(),
            system: self.system.clone(),
            reasoning_effort: self.reasoning_effort,
            messages: vec![ChatMessage::new(MessageRole::User, &task.prompt)],
            max_tokens: self.max_tokens,
        }
    }
}

type Admission = std::result::Result<u64, BackendError>;

struct Job {
    task: StartTask,
    cancellation: CancellationToken,
    admitted: oneshot::Sender<Admission>,
    approval: harness::Inbox,
    trim: harness::Trim,
}

struct Active {
    task_id: String,
    cancellation: CancellationToken,
    approval: harness::Port,
    trim: harness::Trim,
}

type Slot = Arc<Mutex<Option<Active>>>;

pub(crate) enum Engine {
    Byok(Box<TurnRoutes>),
    Profile {
        profile: flint_protocol::CliEngineProfile,
        digest: [u8; 32],
    },
    Cli {
        directory: PathBuf,
        digest: [u8; 32],
        kind: flint_storage::CliAdapter,
    },
}

pub struct SessionBackend {
    history: SessionHistory,
    session: String,
    store: PathBuf,
    active: Slot,
    jobs: mpsc::Sender<Job>,
    changes: watch::Receiver<Option<u64>>,
    readers: Arc<Semaphore>,
    worker: thread::JoinHandle<Result<()>>,
    workspace: bool,
    cli: bool,
    accepts_approvals: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

fn unavailable() -> BackendError {
    BackendError::Unavailable {
        reason: "Ask owner or reader unavailable".into(),
    }
}

fn rejected() -> BackendError {
    BackendError::Rejected {
        reason: "invalid or conflicting Ask request".into(),
    }
}

impl SessionBackend {
    /// Take the same OS lock and run the same interruption recovery as the
    /// sandbox owner. No DB operations or blocking waits on the caller's runtime.
    pub async fn open(store: &Path, session: &str, config: AskConfig) -> Result<Self> {
        Self::open_owner(
            store,
            session,
            Engine::Byok(Box::new(TurnRoutes {
                chat_id: None,
                primary: Route::Api(config),
                mcp: Default::default(),
                rules: Vec::new(),
                images: Vec::new(),
                summarizer: None,
                executor: None,
            })),
            None,
            None,
        )
        .await
    }

    /// Desktop retains the execution lock across all its single-turn writers.
    pub(crate) async fn open_chat(
        owner: &ExecutionWorker,
        session: &str,
        engine: Engine,
        workspace: Option<PathBuf>,
        output: flint_cli_host::Capture,
    ) -> Result<Self> {
        Self::open_owner(
            &owner.store,
            session,
            engine,
            Some((Arc::clone(&owner._owner), output)),
            workspace,
        )
        .await
    }

    pub(crate) fn trim_tools(&self) -> Result<u32> {
        let active = self.active.lock().map_err(|_| ExecutionError::Worker)?;
        active.as_ref().map_or(Ok(0), |job| job.trim.request())
    }

    pub(crate) async fn wait_finished(&self) {
        let mut changes = self.changes.clone();
        // The worker publishes Some(head) only after its terminal commit.
        // Channel closure also wakes the owner on panic or recovery failure.
        let _ = changes.wait_for(Option::is_some).await;
    }

    pub(crate) fn busy(&self) -> Result<bool> {
        if self.worker.is_finished() {
            return Ok(false);
        }
        Ok(self
            .active
            .lock()
            .map_err(|_| ExecutionError::Worker)?
            .is_some())
    }

    async fn open_owner(
        store: &Path,
        session: &str,
        engine: Engine,
        desktop: Option<(Arc<crate::ExecutionLock>, flint_cli_host::Capture)>,
        workspace: Option<PathBuf>,
    ) -> Result<Self> {
        let cli = !matches!(engine, Engine::Byok(_));
        // A plain desktop chat can still launch a local planner or summarizer.
        // Keep the restricted API-only backend's control surface unchanged.
        let accepts_approvals = workspace.is_some()
            || match &engine {
                Engine::Byok(routes) => {
                    matches!(routes.primary, Route::Local { .. })
                        || matches!(routes.summarizer, Some(Route::Local { .. }))
                }
                _ => true,
            };
        if !valid_id(session)
            || cli && desktop.is_none()
            || matches!(engine, Engine::Cli { .. }) && workspace.is_none()
        {
            return Err(ExecutionError::State);
        }
        if let Engine::Byok(routes) = &engine
            && let Route::Api(config) = &routes.primary
            && (config.max_tokens == 0
                || config.context_limit == Some(0)
                || config.timeout.is_zero()
                || config.timeout > Duration::from_secs(3600))
        {
            return Err(ExecutionError::State);
        }
        let store = store.to_owned();
        let worker_session = session.to_owned();
        let (jobs, mut queue) = mpsc::channel(1);
        let (notify, changes) = watch::channel(None);
        let (ready, started) = oneshot::channel();
        let active = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&active);
        let has_workspace = workspace.is_some();
        let worker = thread::Builder::new()
            .name("flint-ask".into())
            .spawn(move || {
                let (desktop_lock, output) = desktop.unzip();
                let output = output.map(Arc::new);
                let chat = desktop_lock.is_some();
                let mut owner = match desktop_lock {
                    Some(lock) => ExecutionWorker {
                        history: flint_storage::History::open(&store)?,
                        store,
                        interrupted: 0,
                        _owner: lock,
                    },
                    None => ExecutionWorker::acquire(&store)?,
                };
                let runner = match engine {
                    Engine::Byok(routes) => Runner::Byok(ByokClient::new()?, routes),
                    Engine::Profile { profile, digest } => {
                        Runner::Cli(cli::Driver::Profile { profile, digest })
                    }
                    Engine::Cli {
                        directory,
                        digest,
                        kind,
                    } => Runner::Cli(cli::Driver::Registered(cli::Adapter {
                        directory,
                        digest,
                        kind,
                    })),
                };
                if ready.send(owner.store.clone()).is_err() {
                    return Ok(());
                }
                let result = catch_unwind(AssertUnwindSafe(|| {
                    while let Some(job) = queue.blocking_recv() {
                        run_job(
                            &mut owner,
                            &runner,
                            job,
                            &slot,
                            &notify,
                            output.as_ref().map(|output| DesktopTurn {
                                output,
                                workspace: workspace.as_deref(),
                            }),
                        )?;
                        if chat {
                            break;
                        }
                    }
                    Ok(())
                }));
                if chat {
                    // Never recover or revoke approvals belonging to another live session.
                    if !matches!(result, Ok(Ok(()))) {
                        owner
                            .history
                            .interrupt_chat(&worker_session, crate::now_ms()?)
                            .map_err(ExecutionError::WorkerRecovery)?;
                    }
                } else {
                    owner
                        .history
                        .disconnect_execution_approvals(crate::now_ms()?)
                        .map_err(ExecutionError::WorkerRecovery)?;
                }
                notify.send_replace(Some(owner.history.event_head(&worker_session)?));
                result.map_err(|_| ExecutionError::Worker)?
            })?;
        let Ok(store) = started.await else {
            join(worker).await?;
            return Err(ExecutionError::Worker);
        };
        Ok(Self {
            history: SessionHistory::bind(&store, session)?,
            session: session.to_owned(),
            store,
            jobs,
            changes,
            active,
            readers: Arc::new(Semaphore::new(8)),
            worker,
            workspace: has_workspace,
            cli,
            accepts_approvals,
        })
    }

    pub fn history(&self) -> &SessionHistory {
        &self.history
    }

    /// Cancel outstanding work and wait for publication and owner release.
    /// A turn that already sealed its outcome finishes publishing that outcome.
    pub async fn cancel_and_shutdown(self) -> Result<()> {
        let cancellation = self.cancel_active();
        self.shutdown().await?;
        cancellation
    }

    pub(crate) fn cancel_active(&self) -> Result<()> {
        self.active
            .lock()
            .map_err(|_| ExecutionError::Worker)
            .map(|slot| {
                if let Some(active) = slot.as_ref() {
                    active.cancellation.cancel();
                }
            })
    }

    /// Drain accepted work, propagate background failure and release the owner lock.
    pub async fn shutdown(self) -> Result<()> {
        drop(self.jobs);
        let result = self.history.shutdown().await;
        join(self.worker).await?;
        result
    }

    fn reader(&self) -> std::result::Result<Reader, BackendError> {
        let permit = Arc::clone(&self.readers)
            .try_acquire_owned()
            .map_err(|_| unavailable())?;
        Ok(Reader::new(
            self.store.clone(),
            self.session.clone(),
            self.changes.clone(),
            permit,
        ))
    }

    fn submit(
        &self,
        task: StartTask,
    ) -> std::result::Result<oneshot::Receiver<Admission>, BackendError> {
        let mut slot = self.active.lock().map_err(|_| unavailable())?;
        if slot.is_some() {
            return Err(unavailable());
        }
        let cancellation = CancellationToken::new();
        let (port, approval) = harness::approval_channel();
        let trim = harness::Trim::default();
        let active = Active {
            trim: trim.clone(),
            task_id: task.task_id.clone(),
            cancellation: cancellation.clone(),
            approval: port,
        };
        let (admitted, reply) = oneshot::channel();
        self.jobs
            .try_send(Job {
                trim,
                task,
                cancellation,
                admitted,
                approval,
            })
            .map_err(|_| unavailable())?;
        *slot = Some(active);
        Ok(reply)
    }
}

async fn join(worker: thread::JoinHandle<Result<()>>) -> Result<()> {
    tokio::task::spawn_blocking(move || worker.join())
        .await
        .map_err(|_| ExecutionError::Worker)?
        .map_err(|_| ExecutionError::Worker)?
}

#[derive(Clone, Copy)]
struct DesktopTurn<'a> {
    output: &'a Arc<flint_cli_host::Capture>,
    workspace: Option<&'a Path>,
}

enum Runner {
    Byok(ByokClient, Box<TurnRoutes>),
    Cli(cli::Driver),
}

fn run_job(
    owner: &mut ExecutionWorker,
    runner: &Runner,
    job: Job,
    slot: &Slot,
    notify: &watch::Sender<Option<u64>>,
    desktop: Option<DesktopTurn<'_>>,
) -> Result<()> {
    // Resolve once per turn, from the selected project (before any temporary
    // checkout). Do not persist the expanded local file in the transcript.
    let skill = if let Some(chat) = &desktop {
        match crate::desktop::skill_constraint(chat.workspace, &owner.store, &job.task.prompt) {
            Ok(skill) => skill,
            Err(error) => {
                slot.lock().map_err(|_| ExecutionError::Worker)?.take();
                drop(job.admitted.send(Err(error)));
                return Ok(());
            }
        }
    } else {
        String::new()
    };
    let chat_id = match runner {
        Runner::Cli(_) => crate::desktop::chat_number(&job.task.session_id),
        Runner::Byok(_, routes) => routes.chat_id,
    };
    let goal = match harness::goal_anchor(&owner.history, chat_id) {
        Ok(goal) => goal,
        Err(error) => {
            slot.lock().map_err(|_| ExecutionError::Worker)?.take();
            drop(job.admitted.send(Err(crate::desktop::goal_error(error))));
            return Ok(());
        }
    };
    let (client, routes) = match runner {
        Runner::Cli(adapter) => {
            return cli::run(
                owner,
                job,
                slot,
                notify,
                desktop.ok_or(ExecutionError::State)?,
                adapter,
                &(skill + &goal),
            );
        }
        Runner::Byok(client, routes) => (client, routes),
    };
    let include_context = desktop.is_some();
    let Job {
        trim,
        task,
        cancellation,
        admitted,
        approval,
    } = job;
    let seal = || {
        slot.lock()
            .map_err(|_| ExecutionError::Worker)?
            .take()
            .ok_or(ExecutionError::State)?;
        Ok(())
    };
    let config = &routes.primary;
    let mut chat = config.chat(&task);
    let message = chat.messages.last_mut().ok_or(ExecutionError::State)?;
    message.content.push_str(&skill);
    message.attach_images(&routes.images)?;
    let mut allowance = summary::Allowance::new(match config {
        Route::Api(config) => config.timeout,
        Route::Local { .. } => Duration::from_secs(600),
    });
    // Classify the selected root before admission and any network wait,
    // including a background summary. Provision Git only if tools are needed.
    let workspace = desktop
        .as_ref()
        .and_then(|chat| chat.workspace)
        .map(|root| -> Result<_> {
            let tools =
                flint_core::NativeTools::open(root, flint_storage::History::open(&owner.store)?)?;
            tools.verify_root(root)?;
            let workspace = if owner.history.pending_checkout(&task.session_id)?.is_some() {
                harness::Workspace::PendingGit(root)
            } else {
                harness::Workspace::select(root, task.mode)
            };
            Ok((workspace, tools))
        })
        .transpose()?;
    let capacity = config
        .input_capacity()
        .saturating_sub(goal.len() + skill.len());
    let batch = if let (true, Some(route)) = (include_context, &routes.summarizer) {
        summary::prepare(&owner.history, &task, route, capacity, &goal)?
    } else {
        None
    };
    if include_context {
        summary::attach(
            &mut chat,
            owner
                .history
                .chat_context_for_turn(&task.session_id, capacity)?,
            routes,
        );
    }
    let now = crate::now_ms()?;
    let executor = routes
        .executor
        .as_ref()
        .map(|route| {
            route
                .meter(&route.chat(&task), now)
                .map(|meter| (route, meter))
        })
        .transpose();
    let (Ok(meter), Ok(executor)) = (config.meter(&chat, now), executor) else {
        seal()?;
        drop(admitted.send(Err(rejected())));
        return Ok(());
    };
    let mut writer = match owner.history.start_routed_ask(
        (&task.session_id, routes.chat_id),
        &task.task_id,
        &task.turn_id,
        (&task.prompt, &routes.images),
        &meter.initial,
        now,
    ) {
        Ok(writer) => writer,
        Err(error) => {
            seal()?;
            let error = match error {
                HistoryError::Invalid(_) | HistoryError::UsageIdentity => rejected(),
                _ => unavailable(),
            };
            // A caller can abandon the start future; it no longer needs a reply.
            drop(admitted.send(Err(error)));
            return Ok(());
        }
    };
    let first = writer.first_sequence().ok_or(ExecutionError::State)?;
    // Once committed the owner runs independently of the initiating reader.
    drop(admitted.send(Ok(first)));
    let summarizing = batch.is_some();
    let summary = (|| -> Result<()> {
        if let (Some(route), Some(batch)) = (&routes.summarizer, batch) {
            summary::Job {
                desktop: desktop.ok_or(ExecutionError::State)?,
                approval: &approval,
                task: &task,
                route,
                routes,
                capacity,
                cancellation: &cancellation,
                client,
                notify,
                store: &owner.store,
            }
            .run(batch, &mut writer, &mut chat, &mut allowance)?;
        }
        if routes.executor.is_some()
            || allowance.summary_bytes > 0
            || matches!(config, Route::Local { .. })
        {
            writer.record_workflow(&flint_protocol::Payload::UsageUpdated {
                usage: Box::new(meter.initial.clone()),
            })?;
            notify.send_replace(None);
        }
        Ok(())
    })();
    // Freeze all request inputs on this blocking owner before admission.
    let prepared = summary.and_then(|()| -> Result<_> {
        if workspace.is_some() {
            return Ok(None);
        }
        // A plain chat may also have waited on a summary while the user
        // edited the checklist. Its writer holds the main history handle.
        let goal = if summarizing {
            harness::goal_anchor(
                &flint_storage::History::read_only(&owner.store)?,
                routes.chat_id,
            )?
        } else {
            goal
        };
        if !goal.is_empty() {
            chat.system.get_or_insert_with(String::new).push_str(&goal);
        }
        let step = config.prepare(
            &chat,
            &flint_core::ToolConversation::new(chat.format),
            &[],
            false,
            &routes.mcp.keys,
        )?;
        if include_context
            && !allowance.budget.reserve(
                meter.initial.cost.as_ref(),
                step.bytes(),
                chat.max_tokens,
            )?
        {
            return Err(flint_core::ByokError::BudgetExceeded.into());
        }
        Ok(Some(step))
    });
    let plain = match prepared {
        Ok(step) => step,
        Err(error) => {
            seal()?;
            let outcome = super::failure_outcome(&error);
            writer.finish(outcome, crate::now_ms()?)?;
            notify.send_replace(None);
            return match error {
                ExecutionError::Byok(_) => Ok(()),
                error => Err(error),
            };
        }
    };
    if let Some((workspace, tools)) = workspace {
        let result = harness::run(
            harness::Turn {
                allowance,
                loop_guard: Default::default(),
                trim,
                output: desktop.ok_or(ExecutionError::State)?.output,
                workspace,
                store: &owner.store,
                task: &task,
                rules: &routes.rules,
                chat_id: routes.chat_id,
                skill: &skill,
                mcp: &routes.mcp,
                config,
                executor,
                chat,
                approval,
                client,
                writer,
                meter: &meter,
                cancellation,
                notify,
            },
            tools,
            seal,
        );
        return match result {
            Err(ExecutionError::Byok(_)) => Ok(()),
            result => result,
        };
    }
    let prepared = match plain.ok_or(ExecutionError::State)? {
        Prepared::Api(request) => request,
        Prepared::Local(driver, input) => {
            let mut channel = harness::Approval {
                inbox: &approval,
                cancellation: &cancellation,
                writer: &mut writer,
                notify,
            };
            let result = cli::routed::Step {
                driver,
                planner: *config.role() == ModelRole::Planner,
                task: &task,
                desktop: desktop.ok_or(ExecutionError::State)?,
                store: &owner.store,
                keys: &routes.mcp.keys,
                deadline: allowance.deadline,
            }
            .run(
                &mut channel,
                &mut flint_storage::History::open(&owner.store)?,
                meter.initial.clone(),
                &input,
                "cli-role-0".into(),
            );
            seal()?;
            let outcome = match &result {
                _ if cancellation.is_cancelled() => AskOutcome::Cancelled,
                Ok(text) => {
                    let mut tail = text.as_str();
                    while !tail.is_empty() {
                        let (part, rest) = tail.split_at(tail.floor_char_boundary(8192));
                        channel
                            .publish(flint_protocol::Payload::TextDelta { text: part.into() })?;
                        tail = rest;
                    }
                    AskOutcome::Answered(text)
                }
                Err(err) => super::failure_outcome(err),
            };
            writer.finish(outcome, crate::now_ms()?)?;
            notify.send_replace(None);
            return match result {
                Ok(_) | Err(ExecutionError::Byok(_)) => Ok(()),
                Err(err) => Err(err),
            };
        }
    };
    notify.send_replace(None);
    let result = (|| -> Result<_> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()?;
        stream::Step {
            client,
            cancellation: &cancellation,
            deadline: tokio::time::Instant::from_std(allowance.deadline),
            writer: &mut writer,
            notify,
            meter: &meter,
            first: true,
            staged: false,
        }
        .run(&runtime, prepared, &mut 0)
    })();
    seal()?;
    let outcome = match &result {
        Ok(_) | Err(ExecutionError::Byok(_)) if cancellation.is_cancelled() => {
            AskOutcome::Cancelled
        }
        Ok(step) if step.round.is_none() && !step.text.trim().is_empty() => {
            AskOutcome::Answered(&step.text)
        }
        Ok(_) => AskOutcome::Failed,
        Err(error) => super::failure_outcome(error),
    };
    writer.finish(outcome, crate::now_ms()?)?;
    notify.send_replace(None);
    match result {
        Ok(_) | Err(ExecutionError::Byok(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

impl AgentBackend for SessionBackend {
    fn capabilities(&self) -> BackendCapabilities {
        if self.cli {
            return cli::capabilities();
        }
        BackendCapabilities {
            kind: EngineKind::Byok,
            modes: if self.workspace {
                vec![
                    AgentMode::Ask,
                    AgentMode::Plan,
                    AgentMode::SandboxAuto,
                    AgentMode::FullAuto,
                ]
            } else {
                vec![AgentMode::Ask]
            },
            can_pause: false,
            can_resume: false,
            can_intercept_effects: self.workspace,
        }
    }

    fn start(&self, request: StartTask) -> BackendFuture<'_, EventStream> {
        Box::pin(async move {
            if !self.capabilities().supports(request.mode) {
                return Err(BackendError::Unsupported {
                    capability: "only Ask is supported".into(),
                });
            }
            if request.session_id != self.session
                || !valid_id(&request.task_id)
                || !valid_id(&request.turn_id)
                || !Self::valid_prompt(&request.prompt)
            {
                return Err(rejected());
            }
            let reader = self.reader()?;
            let first = self.submit(request)?.await.map_err(|_| unavailable())??;
            Ok(reader.for_turn(first))
        })
    }

    fn subscribe(&self, cursor: SessionCursor) -> BackendFuture<'_, EventStream> {
        Box::pin(async move {
            if cursor.session_id != self.session {
                return Err(rejected());
            }
            self.reader()?
                .for_session(cursor.after.map_or(0, |value| value.0))
                .await
        })
    }

    fn control(&self, command: BackendControl) -> BackendFuture<'_, ()> {
        Box::pin(async move {
            if matches!(command, BackendControl::Reply { .. }) && !self.accepts_approvals {
                return Err(BackendError::Unsupported {
                    capability: "approval control requires a workspace or local CLI".into(),
                });
            }
            let task_id = match &command {
                BackendControl::Cancel { task_id } | BackendControl::Reply { task_id, .. } => {
                    task_id
                }
                _ => {
                    return Err(BackendError::Unsupported {
                        capability: "unsupported task control".into(),
                    });
                }
            };
            let slot = self.active.lock().map_err(|_| unavailable())?;
            let active = slot
                .as_ref()
                .filter(|active| &active.task_id == task_id)
                .ok_or_else(rejected)?;
            if self.jobs.is_closed() {
                return Err(unavailable());
            }
            match command {
                BackendControl::Cancel { .. } => {
                    active.cancellation.cancel();
                    Ok(())
                }
                BackendControl::Reply {
                    request_id,
                    approved,
                    ..
                } => active
                    .approval
                    .reply(&request_id, approved)
                    .map_err(|_| rejected()),
                _ => Err(rejected()),
            }
        })
    }
}

impl SessionBackend {
    pub(crate) fn valid_prompt(prompt: &str) -> bool {
        prompt.len() <= 64 * 1024 && !prompt.trim().is_empty()
    }
}
