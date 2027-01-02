use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
const STARTUP: Duration = Duration::from_secs(15);
const HEARTBEAT_BATCH: usize = 60;
const POLL_BATCH: usize = 256;

enum Exit {
    Stopped,
    Heartbeat(Workspaces),
    Worker(Rc<Worker>),
}

const INSTALL_REQUIRED: &str = "service requires an installed, fully provisioned accepting engine";

/// Tracks whether each child kind has completed one successful iteration.
/// Readiness is announced only once every kind is healthy, so a supervisor
/// that merely spawned its children (or whose children fail on their first
/// poll) never reports readiness.
#[derive(Default)]
struct HealthGate {
    owner: AtomicBool,
    heartbeat: AtomicBool,
    worker: AtomicBool,
}

impl HealthGate {
    fn mark_owner(&self) {
        self.owner.store(true, Ordering::SeqCst);
    }

    fn mark_heartbeat(&self) {
        self.heartbeat.store(true, Ordering::SeqCst);
    }

    fn mark_worker(&self) {
        self.worker.store(true, Ordering::SeqCst);
    }

    fn all_healthy(&self) -> bool {
        self.owner.load(Ordering::SeqCst)
            && self.heartbeat.load(Ordering::SeqCst)
            && self.worker.load(Ordering::SeqCst)
    }
}

/// Poll until every child kind has proven itself healthy, or the caller
/// bounds the wait. Returns only on success; a child that exits before
/// marking its flag simply never satisfies the gate.
async fn await_health_gate(gate: &HealthGate) -> Result<()> {
    loop {
        if gate.all_healthy() {
            return Ok(());
        }
        sleep(Duration::from_millis(50)).await;
    }
}

/// Combine the primary supervisor outcome (signal or first child exit) with
/// the bounded drain outcome. The service reports `{"stopped": true}` and
/// exits successfully only when both succeeded; any primary failure or any
/// drain failure is a nonzero exit.
fn supervise_result(primary: Result<()>, drained: Result<()>) -> Result<Value> {
    primary?;
    drained.map(|()| json!({"stopped": true}))
}

async fn check_install(pool: &PgPool) -> Result<()> {
    let provisioned: bool = sqlx::query_scalar(
        "SELECT count(DISTINCT slot) = 64
         FROM flow.shard WHERE engine_version = $1 AND accepting AND slot BETWEEN 0 AND 63",
    )
    .bind(ENGINE_VERSION)
    .fetch_one(pool)
    .await
    .map_err(|_| INSTALL_REQUIRED)?;
    let missing = owner::missing_tables(pool)
        .await
        .map_err(|_| INSTALL_REQUIRED)?;
    (provisioned && missing.is_empty())
        .then_some(())
        .ok_or(INSTALL_REQUIRED)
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
    let (owner, worker, spaces) = timeout(STARTUP, prepare(identity, root))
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
    owner::upgrade_receipts(&pool)
        .await
        .map_err(|_| INSTALL_REQUIRED)?;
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
        remote: None,
    });
    worker
        .tick("local_lease")
        .await
        .map_err(|_| "service worker failed")?;
    Ok((controller, worker, spaces))
}

async fn supervise(
    owner: Owner<LocalPolicy>,
    worker: Rc<Worker>,
    spaces: Workspaces,
    jobs: u8,
) -> Result<Value> {
    let mut term = signal(SignalKind::terminate()).map_err(|_| "cannot register SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| "cannot register SIGINT")?;
    let stop = CancellationToken::new();
    let gate = Arc::new(HealthGate::default());
    let mut children = JoinSet::new();
    let shutdown = stop.child_token();
    children.spawn_local(owner_child(owner, shutdown, Arc::clone(&gate)));
    children.spawn_local(heartbeat(spaces, stop.child_token(), Arc::clone(&gate)));
    for _ in 0..jobs {
        children.spawn_local(local_worker(
            Rc::clone(&worker),
            stop.child_token(),
            Arc::clone(&gate),
        ));
    }
    // Readiness is announced only after every child kind has completed a
    // successful iteration. A child that fails before marking its health
    // flag fails the supervisor without ever printing readiness.
    let result = match timeout(STARTUP, await_health_gate(&gate)).await {
        Ok(Ok(())) => match announce(jobs) {
            Ok(()) => tokio::select! {
                result = renew_batches(&mut children, &stop, &gate) => result,
                _ = term.recv() => Ok(()),
                _ = interrupt.recv() => Ok(()),
            },
            Err(error) => Err(error),
        },
        Ok(Err(error)) => Err(error),
        Err(_) => Err("service children not healthy"),
    };
    stop.cancel();
    let drained = timeout(DRAIN, drain(&mut children)).await;
    match drained {
        Ok(inner) => supervise_result(result, inner),
        Err(_) => Err("service drain timed out"),
    }
}

async fn renew_batches(
    children: &mut JoinSet<Result<Exit>>,
    stop: &CancellationToken,
    gate: &Arc<HealthGate>,
) -> Result<()> {
    while let Some(child) = children.join_next().await {
        match child.map_err(|_| "service child failed")?? {
            Exit::Stopped => return Err("service child exited unexpectedly"),
            Exit::Heartbeat(spaces) => {
                children.spawn_local(heartbeat(spaces, stop.child_token(), Arc::clone(gate)))
            }
            Exit::Worker(worker) => {
                children.spawn_local(local_worker(worker, stop.child_token(), Arc::clone(gate)))
            }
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

async fn owner_child(
    mut owner: Owner<LocalPolicy>,
    stop: CancellationToken,
    gate: Arc<HealthGate>,
) -> Result<Exit> {
    // Health probe: one successful owner tick before the supervisor may
    // announce readiness. A failing tick fails the supervisor with no
    // readiness line.
    owner.tick().await.map_err(|_| "service owner failed")?;
    gate.mark_owner();
    owner
        .run(stop)
        .await
        .map(|()| Exit::Stopped)
        .map_err(|_| "service owner failed")
}

async fn heartbeat(
    spaces: Workspaces,
    stop: CancellationToken,
    gate: Arc<HealthGate>,
) -> Result<Exit> {
    for _ in 0..HEARTBEAT_BATCH {
        tokio::select! {
            _ = stop.cancelled() => return Ok(Exit::Stopped),
            _ = sleep(Duration::from_secs(5)) => spaces.heartbeat().await.map_err(|_| "service heartbeat failed")?,
        }
        gate.mark_heartbeat();
    }
    Ok(Exit::Heartbeat(spaces))
}

async fn local_worker(
    worker: Rc<Worker>,
    stop: CancellationToken,
    gate: Arc<HealthGate>,
) -> Result<Exit> {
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
        gate.mark_worker();
    }
    Ok(Exit::Worker(worker))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_gate_requires_every_child_kind() {
        let gate = HealthGate::default();
        assert!(!gate.all_healthy());
        gate.mark_worker();
        assert!(!gate.all_healthy(), "worker alone is not readiness");
        gate.mark_heartbeat();
        assert!(!gate.all_healthy(), "worker+heartbeat is not readiness");
        gate.mark_owner();
        assert!(gate.all_healthy());
    }

    #[test]
    fn supervise_result_ok_only_when_signal_and_drain_succeed() {
        assert_eq!(
            supervise_result(Ok(()), Ok(())).unwrap(),
            json!({"stopped": true})
        );
    }

    #[test]
    fn supervise_result_primary_failure_is_nonzero_even_if_drain_ok() {
        // A worker/owner child failure after readiness must exit nonzero,
        // not drain gracefully into success.
        assert_eq!(
            supervise_result(Err("service worker failed"), Ok(())).unwrap_err(),
            "service worker failed"
        );
        assert_eq!(
            supervise_result(Err("service owner failed"), Ok(())).unwrap_err(),
            "service owner failed"
        );
    }

    #[test]
    fn supervise_result_drain_failure_is_nonzero() {
        assert_eq!(
            supervise_result(Ok(()), Err("service worker failed")).unwrap_err(),
            "service worker failed"
        );
    }

    #[test]
    fn supervise_result_signal_with_healthy_drain_is_success() {
        // TERM/INT with all children stopping cleanly is the only success path.
        assert!(supervise_result(Ok(()), Ok(())).is_ok());
        assert!(supervise_result(Ok(()), Err("service heartbeat failed")).is_err());
    }
}
