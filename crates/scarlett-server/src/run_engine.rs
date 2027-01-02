use std::num::NonZeroU8;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use scarlett_flow::engine::{Admission, Event};
use scarlett_runtime::flow::owner::{
    self, AdmitRequest, Owner, Policy, PolicyView, Reply, RouteRequest, StandardPolicy,
};
use scarlett_runtime::flow::steps::model::Model;
use scarlett_runtime::flow::steps::workspace::{Capabilities, Workspaces};
use scarlett_runtime::flow::steps::Worker;
use sqlx::PgPool;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::launch_environment;

const HEARTBEAT: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_millis(250);
const DRAIN: Duration = Duration::from_secs(15);
const DEFAULT_MODEL_COST_MICROUSD: i64 = 1_000;

#[derive(Clone, Debug)]
struct Settings {
    owner: String,
    machine: String,
    root: PathBuf,
    jobs: u8,
    model_cost: i64,
    model: Option<(String, String)>,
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
    matches!(
        read("SCARLETT_RUN_ENGINE").as_deref().map(str::trim),
        Some("1" | "true")
    )
}

fn settings(model: Option<(String, String)>) -> Result<Settings, String> {
    let owner = read("SCARLETT_RUN_ENGINE_OWNER").unwrap_or_else(|| "scarlett-server".to_owned());
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_owned());
    let machine = read("SCARLETT_RUN_ENGINE_MACHINE")
        .unwrap_or_else(|| format!("{host}-{}", std::process::id()));
    if owner.trim().is_empty()
        || owner.len() > 256
        || owner.chars().any(char::is_control)
        || machine.trim().is_empty()
        || machine.len() > 123
        || machine.chars().any(char::is_control)
    {
        return Err("invalid run engine identity".into());
    }
    let root = match read("SCARLETT_RUN_WORKSPACE_ROOT") {
        Some(path) => PathBuf::from(path),
        None => crate::catalog_environment::app_data_dir()
            .map(|path| path.join("flow-workspaces"))
            .ok_or_else(|| "SCARLETT_RUN_WORKSPACE_ROOT needs a home directory".to_owned())?,
    };
    if !root.is_absolute() || root.components().count() >= 64 {
        return Err("invalid run engine workspace root".into());
    }
    let jobs = number("SCARLETT_RUN_ENGINE_JOBS", 2, 1, 16)? as u8;
    let model_cost = number(
        "SCARLETT_RUN_MODEL_COST_MICROUSD",
        DEFAULT_MODEL_COST_MICROUSD,
        1,
        1_000_000_000,
    )?;
    Ok(Settings {
        owner,
        machine,
        root,
        jobs,
        model_cost,
        model,
    })
}

#[derive(Clone)]
struct ServerPolicy {
    standard: StandardPolicy,
    model: bool,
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
            "model" if !self.model => self.blocked(request, "model unavailable"),
            "model" => self.standard.admit(view, request),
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
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    async fn drain(mut self) -> Result<(), std::io::Error> {
        self.stop.cancel();
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || thread.join())
            .await
            .map_err(std::io::Error::other)?
            .map_err(|_| std::io::Error::other("run engine thread panicked"))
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
        tokio::task::LocalSet::new()
            .run_until(run(settings, pool, stop))
            .await
    })
}

async fn run(settings: Settings, pool: PgPool, stop: CancellationToken) -> Result<(), String> {
    let policy = ServerPolicy {
        standard: StandardPolicy {
            model_cost: settings.model_cost,
            approve_publish: false,
        },
        model: settings.model.is_some(),
    };
    let spaces = Rc::new(
        Workspaces::new(
            pool.clone(),
            settings.machine.clone(),
            settings.owner.clone(),
            settings.root.clone(),
            None,
        )
        .await
        .map_err(|error| format!("run engine workspaces: {error}"))?
        .with_capabilities(Capabilities {
            model: settings.model.is_some(),
            judge: false,
        }),
    );
    spaces
        .heartbeat()
        .await
        .map_err(|error| format!("run engine heartbeat: {error}"))?;
    let model = match &settings.model {
        Some((base, bearer)) => Some(
            Model::new(base, bearer.clone(), pool.clone())
                .map_err(|error| format!("run engine model: {error}"))?,
        ),
        None => None,
    };
    let worker = Rc::new(Worker {
        pool: pool.clone(),
        machine: settings.machine.clone(),
        owner: settings.owner.clone(),
        model,
        judge: None,
        publish: None,
    });
    let owner = Owner::new(
        pool.clone(),
        settings.owner.clone(),
        settings.machine.clone(),
        policy,
    );
    let jobs = NonZeroU8::new(settings.jobs).ok_or("run engine jobs must be positive")?;
    let mut children = JoinSet::new();
    children.spawn_local(owner_child(owner, stop.child_token()));
    children.spawn_local(heartbeat_child(Rc::clone(&spaces), stop.child_token()));
    children.spawn_local(space_child(Rc::clone(&spaces), stop.child_token()));
    children.spawn_local(worker_child(Rc::clone(&worker), stop.child_token(), jobs));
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
    loop {
        tokio::select! {
            () = stop.cancelled() => return Ok(()),
            child = children.join_next() => {
                return match child {
                    Some(Ok(Ok(()))) => Err("run engine child stopped".into()),
                    Some(Ok(Err(error))) => Err(error),
                    Some(Err(error)) => Err(format!("run engine child: {error}")),
                    None => Err("run engine has no active children".into()),
                };
            }
        }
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
    model: Option<(String, String)>,
) -> Result<Option<Engine>, std::io::Error> {
    if !enabled(read) {
        return Ok(None);
    }
    let settings = settings(model).map_err(std::io::Error::other)?;
    owner::install(pool)
        .await
        .map_err(|error| std::io::Error::other(format!("run engine install: {error}")))?;
    let stop = CancellationToken::new();
    let child = stop.clone();
    let thread_pool = pool.clone();
    let thread = std::thread::Builder::new()
        .name("scarlett-run-engine".into())
        .spawn(move || {
            if let Err(error) = supervise(settings, thread_pool, child.clone()) {
                eprintln!("run engine stopped: {error}");
            }
            child.cancel();
        })
        .map_err(std::io::Error::other)?;
    Ok(Some(Engine {
        stop,
        thread: Some(thread),
    }))
}
