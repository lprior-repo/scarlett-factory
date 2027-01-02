use std::num::NonZeroU8;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use scarlett_flow::engine::{Admission, Event};
use scarlett_runtime::flow::owner::{
    self, AdmitRequest, Owner, Policy, PolicyView, Reply, RouteRequest, StandardPolicy,
};
use scarlett_runtime::flow::steps::Worker;
use scarlett_runtime::flow::steps::model::Model;
use scarlett_runtime::flow::steps::workspace::{Capabilities, Workspaces};
use sqlx::PgPool;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::units::run_api::configuration::{PgConfigurationStore, SettingsHostProcessPolicy};
use crate::units::run_api::run_environment::RunEnvironmentResolver;
use crate::units::run_api_sandboxes_launch::RunSandboxLauncher;
use crate::{launch_environment, run_identity::RunIdentity};

const HEARTBEAT: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_millis(250);
const DRAIN: Duration = Duration::from_secs(15);
const DEFAULT_MODEL_COST_MICROUSD: i64 = 1_000;
const MAX_RESTARTS: u8 = 5;
const RESTART_BASE: Duration = Duration::from_millis(250);
const RESTART_MAX: Duration = Duration::from_secs(5);
const STABLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Disabled,
    Starting,
    Running,
    Stopped,
    Failed,
}

impl Status {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

struct StateInner {
    status: Status,
    failure: Option<String>,
}

static ENGINE_STATE: Mutex<StateInner> = Mutex::new(StateInner {
    status: if cfg!(test) {
        Status::Running
    } else {
        Status::Disabled
    },
    failure: None,
});

fn shared() -> &'static Mutex<StateInner> {
    &ENGINE_STATE
}

pub(crate) fn status() -> Status {
    shared()
        .lock()
        .map(|state| state.status)
        .unwrap_or(Status::Stopped)
}

pub(crate) fn failure() -> Option<String> {
    shared().lock().ok()?.failure.clone()
}

fn refusal_for(status: Status) -> Option<&'static str> {
    match status {
        Status::Running => None,
        Status::Disabled => Some("durable run engine is disabled"),
        Status::Starting => Some("durable run engine is starting"),
        Status::Stopped => Some("durable run engine is stopped"),
        Status::Failed => Some("durable run engine has failed"),
    }
}

pub(crate) fn refusal() -> Option<&'static str> {
    refusal_for(status())
}

fn set_shared(status: Status, failure: Option<String>) {
    if let Ok(mut state) = shared().lock() {
        state.status = status;
        state.failure = failure;
    }
}

fn reset_after_healthy(restarts: u8, healthy: bool) -> u8 {
    if healthy { 0 } else { restarts }
}

fn restart_delay(restarts: u8, error: String) -> Result<Duration, String> {
    if restarts > MAX_RESTARTS {
        return Err(error);
    }
    let mut delay = RESTART_BASE;
    for _ in 1..restarts {
        delay = (delay * 2).min(RESTART_MAX);
    }
    Ok(delay)
}

#[derive(Clone, Debug)]
pub(crate) enum ModelAvailability {
    Unavailable,
    Local(String),
    CloudRequiresRunScope,
}

impl ModelAvailability {
    fn refusal(&self) -> Option<&'static str> {
        match self {
            Self::Local(_) => None,
            Self::Unavailable => Some("model unavailable"),
            Self::CloudRequiresRunScope => Some("cloud workflow models require per-run destination authorization"),
        }
    }
}

#[derive(Clone, Debug)]
struct Settings {
    identity: Arc<RunIdentity>,
    jobs: u8,
    model_cost: i64,
    model: ModelAvailability,
}

fn read(name: &str) -> Option<String> {
    launch_environment::var(name).filter(|value| !value.trim().is_empty())
}

fn number(name: &str, default: i64, min: i64, max: i64) -> Result<i64, String> {
    match read(name) {
        None => Ok(default),
        Some(value) => value
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|parsed| (min..=max).contains(parsed))
            .ok_or_else(|| format!("{name} must be an integer in {min}..={max}")),
    }
}

fn enabled(read: impl Fn(&str) -> Option<String>) -> bool {
    !matches!(
        read("SCARLETT_RUN_ENGINE").as_deref().map(str::trim),
        Some("0" | "false")
    )
}

pub(crate) fn workspace_root() -> Result<PathBuf, std::io::Error> {
    match read("SCARLETT_RUN_WORKSPACE_ROOT") {
        Some(path) => Ok(PathBuf::from(path)),
        None => crate::catalog_environment::app_data_dir()
            .map(|path| path.join("flow-workspaces"))
            .ok_or_else(|| {
                std::io::Error::other("SCARLETT_RUN_WORKSPACE_ROOT needs a home directory")
            }),
    }
}

pub(crate) fn configured_machine() -> Option<String> {
    read("SCARLETT_RUN_ENGINE_MACHINE")
}

fn settings(
    identity: Arc<RunIdentity>,
    model: ModelAvailability,
) -> Result<Settings, String> {
    let jobs = number("SCARLETT_RUN_ENGINE_JOBS", 2, 1, 16)? as u8;
    let model_cost = number(
        "SCARLETT_RUN_MODEL_COST_MICROUSD",
        DEFAULT_MODEL_COST_MICROUSD,
        1,
        1_000_000_000,
    )?;
    Ok(Settings {
        identity,
        jobs,
        model_cost,
        model,
    })
}

#[derive(Clone)]
struct ServerPolicy {
    standard: StandardPolicy,
    model_refusal: Option<&'static str>,
}

impl ServerPolicy {
    fn decided(&self, request: &AdmitRequest, decision: Admission, reserve: i64) -> Reply {
        Reply::Now {
            event: Event::Admitted {
                firing: request.firing,
                attempt: request.attempt,
                decision,
            },
            reserve,
        }
    }

    fn blocked(&self, request: &AdmitRequest, reason: &str) -> Reply {
        self.decided(request, Admission::Block(reason.to_owned()), 0)
    }
}

impl Policy for ServerPolicy {
    fn admit(&self, view: &PolicyView, request: &AdmitRequest) -> Reply {
        if request.firing.is_none() {
            return self.decided(request, Admission::Admit, 0);
        }
        if view.capacity == 0 {
            return Reply::Later;
        }
        match request.kind.as_deref().unwrap_or("noop") {
            "noop" | "ask" | "workflow" | "process" => self.decided(request, Admission::Admit, 0),
            "model" => match self.model_refusal {
                Some(reason) => self.blocked(request, reason),
                None => self.standard.admit(view, request),
            },
            "judge" => self.blocked(request, "judge unavailable"),
            "publish" => self.blocked(request, "publish unavailable"),
            _ => self.blocked(request, "unsupported step"),
        }
    }

    fn route(&self, view: &PolicyView, request: &RouteRequest) -> Reply {
        self.standard.route(view, request)
    }
}

pub(crate) struct Engine {
    stop: CancellationToken,
    thread: Option<std::thread::JoinHandle<Result<(), String>>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Engine {
    pub(crate) fn termination(&self) -> CancellationToken {
        self.stop.clone()
    }

    async fn drain(mut self) -> Result<(), std::io::Error> {
        self.stop.cancel();
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        while !thread.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        thread.join()
            .map_err(|_| std::io::Error::other("run engine thread panicked"))?
            .map_err(std::io::Error::other)
    }
}

pub(crate) async fn drain(engine: Option<Engine>) -> Result<(), std::io::Error> {
    let Some(engine) = engine else {
        return Ok(());
    };
    tokio::time::timeout(Duration::from_secs(20), engine.drain())
        .await
        .map_err(|_| std::io::Error::other("run engine drain timed out"))?
}

fn supervise(settings: Settings, pool: PgPool, stop: CancellationToken) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("run engine runtime: {error}"))?;
    runtime.block_on(async move {
        let mut restarts = 0;
        loop {
            set_shared(Status::Starting, None);
            let attempt_stop = stop.child_token();
            let started = std::time::Instant::now();
            let result = tokio::task::LocalSet::new()
                .run_until(run(settings.clone(), pool.clone(), attempt_stop.clone()))
                .await;
            if stop.is_cancelled() {
                set_shared(Status::Stopped, None);
                return result;
            }
            let healthy = status() == Status::Running && started.elapsed() >= STABLE;
            let error = match result {
                Ok(()) => "run engine stopped".to_owned(),
                Err(error) => error,
            };
            restarts = reset_after_healthy(restarts, healthy) + 1;
            let backoff = match restart_delay(restarts, error.clone()) {
                Ok(delay) => delay,
                Err(error) => {
                    set_shared(Status::Failed, Some(error.clone()));
                    eprintln!("run engine failed after {restarts} attempts: {error}");
                    stop.cancel();
                    return Err(error);
                }
            };
            set_shared(Status::Starting, Some(error.clone()));
            eprintln!("run engine restart {restarts}/{MAX_RESTARTS} after: {error}");
            tokio::select! {
                () = stop.cancelled() => {
                    set_shared(Status::Stopped, None);
                    return Ok(());
                }
                () = tokio::time::sleep(backoff) => {}
            }
        }
    })
}

#[cfg(test)]
#[path = "run_engine-tests.rs"]
mod tests;

async fn run(settings: Settings, pool: PgPool, stop: CancellationToken) -> Result<(), String> {
    let policy = ServerPolicy {
        standard: StandardPolicy {
            model_cost: settings.model_cost,
            approve_publish: false,
        },
        model_refusal: settings.model.refusal(),
    };
    let spaces = Rc::new(
        Workspaces::new(
            pool.clone(),
            settings.identity.machine.clone(),
            settings.identity.process.clone(),
            settings.identity.root.clone(),
            None,
        )
        .await
        .map_err(|error| format!("run engine workspaces: {error}"))?
        .with_capabilities(Capabilities {
            model: policy.model_refusal.is_none(),
            judge: false,
        }),
    );
    spaces
        .heartbeat()
        .await
        .map_err(|error| format!("run engine heartbeat: {error}"))?;
    let model = match &settings.model {
        ModelAvailability::Local(base) => Some(
            Model::new(base, "local".to_owned(), pool.clone())
                .map_err(|error| format!("run engine model: {error}"))?,
        ),
        ModelAvailability::CloudRequiresRunScope | ModelAvailability::Unavailable => None,
    };
    let local_enabled = SettingsHostProcessPolicy::from_environment().local_provider_enabled();
    let resolver: Arc<dyn RunEnvironmentResolver> = Arc::new(PgConfigurationStore::new(
        pool.clone(),
        local_enabled,
    ));
    let worker = Rc::new(Worker {
        pool: pool.clone(),
        machine: settings.identity.machine.clone(),
        owner: settings.identity.process.clone(),
        model,
        judge: None,
        publish: None,
        remote: Some(Arc::new(RunSandboxLauncher::new(pool.clone(), resolver, local_enabled))),
    });
    let owner = Owner::new(
        pool.clone(),
        settings.identity.process.clone(),
        settings.identity.machine.clone(),
        policy,
    );
    let jobs = NonZeroU8::new(settings.jobs).ok_or("run engine jobs must be positive")?;
    let mut children = JoinSet::new();
    children.spawn_local(owner_child(owner, stop.child_token()));
    children.spawn_local(heartbeat_child(Rc::clone(&spaces), stop.child_token()));
    children.spawn_local(space_child(Rc::clone(&spaces), stop.child_token()));
    children.spawn_local(worker_child(Rc::clone(&worker), stop.child_token(), jobs));
    set_shared(Status::Running, None);
    let result = run_children(&mut children, &stop).await;
    stop.cancel();
    let drained = tokio::time::timeout(DRAIN, drain_children(&mut children)).await;
    match (result, drained) {
        (Ok(()), Ok(Ok(()))) => Ok(()),
        (Err(error), _) => Err(error),
        (Ok(()), Ok(Err(error))) => Err(error),
        (Ok(()), Err(_)) => Err("run engine drain timed out".into()),
    }
}

async fn run_children(
    children: &mut JoinSet<Result<(), String>>,
    stop: &CancellationToken,
) -> Result<(), String> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Ok(()),
        child = children.join_next() => match child {
            Some(Ok(Ok(()))) if stop.is_cancelled() => Ok(()),
            Some(Ok(Ok(()))) => Err("run engine child stopped".into()),
            Some(Ok(Err(error))) => Err(error),
            Some(Err(error)) => Err(format!("run engine child: {error}")),
            None => Err("run engine has no active children".into()),
        },
    }
}

async fn drain_children(children: &mut JoinSet<Result<(), String>>) -> Result<(), String> {
    let mut result = Ok(());
    while let Some(child) = children.join_next().await {
        result = result.and(match child {
            Ok(inner) => inner,
            Err(error) => Err(format!("run engine child: {error}")),
        });
    }
    result
}

async fn owner_child(
    mut owner: Owner<ServerPolicy>,
    stop: CancellationToken,
) -> Result<(), String> {
    owner
        .run(stop)
        .await
        .map_err(|error| format!("run engine owner: {error}"))
}

async fn heartbeat_child(spaces: Rc<Workspaces>, stop: CancellationToken) -> Result<(), String> {
    loop {
        tokio::select! {
            () = stop.cancelled() => return Ok(()),
            () = tokio::time::sleep(HEARTBEAT) => {
                spaces
                    .heartbeat()
                    .await
                    .map_err(|error| format!("run engine heartbeat: {error}"))?;
            }
        }
    }
}

async fn space_child(spaces: Rc<Workspaces>, stop: CancellationToken) -> Result<(), String> {
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        match spaces.tick().await {
            Ok(true) => {}
            Ok(false) => {
                tokio::select! {
                    () = stop.cancelled() => return Ok(()),
                    () = tokio::time::sleep(IDLE) => {}
                }
            }
            Err(error) => return Err(format!("run engine workspace: {error}")),
        }
    }
}

async fn worker_child(
    worker: Rc<Worker>,
    stop: CancellationToken,
    jobs: NonZeroU8,
) -> Result<(), String> {
    tokio::select! {
        () = stop.cancelled() => Ok(()),
        result = worker.run(jobs) => result.map_err(|error| format!("run engine worker: {error}")),
    }
}

pub(crate) async fn start(
    pool: &PgPool,
    identity: Arc<RunIdentity>,
    model: ModelAvailability,
) -> Result<Option<Engine>, std::io::Error> {
    if !enabled(read) {
        set_shared(
            Status::Disabled,
            Some("durable run engine is disabled".into()),
        );
        eprintln!("durable run engine disabled; run creation is refused");
        return Ok(None);
    }
    set_shared(Status::Starting, None);
    let settings = settings(identity, model).map_err(std::io::Error::other)?;
    owner::install(pool)
        .await
        .map_err(|error| std::io::Error::other(format!("run engine install: {error}")))?;
    let stop = CancellationToken::new();
    let child = stop.clone();
    let thread_pool = pool.clone();
    let machine = settings.identity.machine.clone();
    let thread = std::thread::Builder::new()
        .name("scarlett-run-engine".into())
        .spawn(move || {
            let _finished = child.clone().drop_guard();
            let result = supervise(settings, thread_pool, child);
            if let Err(error) = &result {
                set_shared(Status::Failed, Some(error.clone()));
                eprintln!("run engine failed: {error}");
            }
            result
        })
        .map_err(std::io::Error::other)?;
    eprintln!("durable run engine started for {machine}");
    Ok(Some(Engine {
        stop,
        thread: Some(thread),
    }))
}
