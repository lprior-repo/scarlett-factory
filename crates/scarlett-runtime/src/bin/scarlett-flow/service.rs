use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use scarlett_runtime::flow::{
    owner::{self, ENGINE_VERSION, Owner, StandardPolicy},
    steps::{Worker, workspace::Workspaces},
    store::inbox,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::{Identity, Result, connect};

const DRAIN: Duration = Duration::from_secs(5);
const HEARTBEAT_BATCH: usize = 60;
const POLL_BATCH: usize = 256;

enum Exit {
    Stopped,
    Heartbeat(Workspaces),
    Worker(Rc<Worker>),
}

const INSTALL_REQUIRED: &str = "service requires an installed, fully provisioned accepting engine";

async fn check_install(pool: &PgPool) -> Result<()> {
    let ready: bool = sqlx::query_scalar(
        "SELECT count(DISTINCT slot) = 64 AND NOT EXISTS (
             SELECT FROM unnest(ARRAY['graph','run','record','snapshot','inbox','step',
                 'timer','machine','scope','budget','awakeables','promises','model_receipt']) AS t(name)
             WHERE to_regclass('flow.' || t.name) IS NULL)
         FROM flow.shard WHERE engine_version = $1 AND accepting AND slot BETWEEN 0 AND 63",
    )
    .bind(ENGINE_VERSION)
    .fetch_one(pool)
    .await
    .map_err(|_| INSTALL_REQUIRED)?;
    ready.then_some(()).ok_or(INSTALL_REQUIRED)
}

struct LocalPolicy(StandardPolicy);

impl owner::Policy for LocalPolicy {
    fn admit(&self, view: &owner::PolicyView, request: &owner::AdmitRequest) -> owner::Reply {
        match request.kind.as_deref() {
            None | Some("noop" | "ask") => self.0.admit(view, request),
            Some(_) => owner::Reply::Later,
        }
    }

    fn route(&self, view: &owner::PolicyView, request: &owner::RouteRequest) -> owner::Reply {
        self.0.route(view, request)
    }
}

pub(super) async fn run(identity: Identity, root: PathBuf, jobs: u8) -> Result<Value> {
    let (owner, worker, spaces) = timeout(Duration::from_secs(15), prepare(identity, root))
        .await
        .map_err(|_| "service startup timed out")??;
    tokio::task::LocalSet::new()
        .run_until(supervise(owner, worker, spaces, jobs))
        .await
}

async fn prepare(
    identity: Identity,
    root: PathBuf,
) -> Result<(Owner<LocalPolicy>, Rc<Worker>, Workspaces)> {
    let Identity { owner, machine } = identity;
    if owner.trim().is_empty()
        || owner.len() > 256
        || owner.chars().any(char::is_control)
        || machine.trim().is_empty()
        || machine.len() > 123
        || machine.chars().any(char::is_control)
    {
        return Err("invalid service identity");
    }
    if !root.is_absolute() || root.components().count() >= 64 {
        return Err("invalid service workspace root");
    }
    let pool = connect().await?;
    check_install(&pool).await?;
    let spaces = Workspaces::new(
        PgPool::clone(&pool),
        machine.to_owned(),
        owner.to_owned(),
        root,
        None,
    )
    .await
    .map_err(|_| "service workspace unavailable")?;
    spaces
        .heartbeat()
        .await
        .map_err(|_| "service heartbeat failed")?;
    let _listener = inbox::listen(&pool)
        .await
        .map_err(|_| "service listener unavailable")?;
    sqlx::query(
        "SELECT s.shard FROM flow.shard s JOIN flow.run r USING (shard)
        WHERE s.engine_version = $1 AND r.status = 'running' AND s.lease_until IS NULL LIMIT 1",
    )
    .bind(ENGINE_VERSION)
    .fetch_optional(&pool)
    .await
    .map_err(|_| "service discovery failed")?;
    let controller = Owner::new(
        PgPool::clone(&pool),
        owner.to_owned(),
        machine.to_owned(),
        LocalPolicy(StandardPolicy::default()),
    );
    let worker = Rc::new(Worker {
        pool,
        machine,
        owner,
        model: None,
        judge: None,
        publish: None,
    });
    worker
        .tick("local_lease")
        .await
        .map_err(|_| "service worker failed")?;
    Ok((controller, worker, spaces))
}

async fn supervise(
    mut owner: Owner<LocalPolicy>,
    worker: Rc<Worker>,
    spaces: Workspaces,
    jobs: u8,
) -> Result<Value> {
    let mut term = signal(SignalKind::terminate()).map_err(|_| "cannot register SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| "cannot register SIGINT")?;
    let stop = CancellationToken::new();
    let mut children = JoinSet::new();
    let shutdown = stop.child_token();
    children.spawn_local(async move {
        owner
            .run(shutdown)
            .await
            .map(|()| Exit::Stopped)
            .map_err(|_| "service owner failed")
    });
    children.spawn_local(heartbeat(spaces, stop.child_token()));
    for _ in 0..jobs {
        children.spawn_local(local_worker(Rc::clone(&worker), stop.child_token()));
    }
    let result = match announce(jobs) {
        Ok(()) => tokio::select! {
            result = renew_batches(&mut children, &stop) => result,
            _ = term.recv() => Ok(()),
            _ = interrupt.recv() => Ok(()),
        },
        Err(error) => Err(error),
    };
    stop.cancel();
    let drained = timeout(DRAIN, drain(&mut children)).await;
    result?;
    drained.map_err(|_| "service drain timed out")??;
    Ok(json!({"stopped": true}))
}

async fn renew_batches(
    children: &mut JoinSet<Result<Exit>>,
    stop: &CancellationToken,
) -> Result<()> {
    while let Some(child) = children.join_next().await {
        match child.map_err(|_| "service child failed")?? {
            Exit::Stopped => return Err("service child exited unexpectedly"),
            Exit::Heartbeat(spaces) => children.spawn_local(heartbeat(spaces, stop.child_token())),
            Exit::Worker(worker) => children.spawn_local(local_worker(worker, stop.child_token())),
        };
    }
    Err("service has no active children")
}

fn announce(jobs: u8) -> Result<()> {
    let ready = json!({"ready": true, "version": ENGINE_VERSION, "jobs": jobs});
    let mut out = std::io::stdout().lock();
    writeln!(out, "{ready}")
        .and_then(|()| out.flush())
        .map_err(|_| "cannot report service readiness")
}

async fn drain(children: &mut JoinSet<Result<Exit>>) -> Result<()> {
    let mut result = Ok(());
    while let Some(child) = children.join_next().await {
        result = result.and(
            child
                .map_err(|_| "service child failed")
                .and_then(|value| value.map(|_| ())),
        );
    }
    result
}

async fn heartbeat(spaces: Workspaces, stop: CancellationToken) -> Result<Exit> {
    for _ in 0..HEARTBEAT_BATCH {
        tokio::select! {
            _ = stop.cancelled() => return Ok(Exit::Stopped),
            _ = sleep(Duration::from_secs(5)) => spaces.heartbeat().await.map_err(|_| "service heartbeat failed")?,
        }
    }
    Ok(Exit::Heartbeat(spaces))
}

async fn local_worker(worker: Rc<Worker>, stop: CancellationToken) -> Result<Exit> {
    for _ in 0..POLL_BATCH {
        if stop.is_cancelled() {
            return Ok(Exit::Stopped);
        }
        if !worker
            .tick("local_lease")
            .await
            .map_err(|_| "service worker failed")?
        {
            tokio::select! {
                _ = stop.cancelled() => return Ok(Exit::Stopped),
                _ = sleep(Duration::from_millis(250)) => (),
            }
        }
    }
    Ok(Exit::Worker(worker))
}
