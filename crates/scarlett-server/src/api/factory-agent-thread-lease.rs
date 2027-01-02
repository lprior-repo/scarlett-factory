#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) const LEASE_TTL: Duration = Duration::from_secs(30);
pub(crate) const RENEW_DEADLINE: Duration = Duration::from_secs(20);
pub(crate) const ORPHAN_GRACE: Duration = Duration::from_secs(120);
const GUARDIAN_INTERVAL: Duration = Duration::from_secs(5);
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const RENEW_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeaseError {
    Conflict,
    Database,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct OwnedScope {
    org_id: Option<String>,
    project_id: Option<Uuid>,
}

impl OwnedScope {
    fn new(org_id: Option<&str>, project_id: Option<Uuid>) -> Self {
        Self {
            org_id: org_id.map(str::to_owned),
            project_id,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ThreadLease {
    pool: PgPool,
    pool_id: usize,
    process: Uuid,
    scope: OwnedScope,
    agent_id: String,
    resource_id: String,
    thread_id: String,
    run_id: String,
    fence: i64,
}

impl ThreadLease {
    async fn renew(&self) -> Result<bool, sqlx::Error> {
        renew_on(&self.pool, self).await
    }

    async fn release(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"DELETE FROM public.scarlett_agent_thread_leases
               WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3
                 AND owner=$4 AND run_id=$5 AND fence=$6
                 AND org_id IS NOT DISTINCT FROM $7 AND project_id IS NOT DISTINCT FROM $8"#,
        )
        .bind(&self.agent_id)
        .bind(&self.resource_id)
        .bind(&self.thread_id)
        .bind(self.process)
        .bind(&self.run_id)
        .bind(self.fence)
        .bind(&self.scope.org_id)
        .bind(self.scope.project_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

async fn renew_on<'e, E>(executor: E, lease: &ThreadLease) -> Result<bool, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = Postgres>,
{
    let renewed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases
           SET expires_at=now()+($9::bigint * interval '1 millisecond')
           WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3
             AND owner=$4 AND run_id=$5 AND fence=$6
             AND org_id IS NOT DISTINCT FROM $7 AND project_id IS NOT DISTINCT FROM $8
             AND expires_at>now() AND NOT abort_requested"#,
    )
    .bind(&lease.agent_id)
    .bind(&lease.resource_id)
    .bind(&lease.thread_id)
    .bind(lease.process)
    .bind(&lease.run_id)
    .bind(lease.fence)
    .bind(&lease.scope.org_id)
    .bind(lease.scope.project_id)
    .bind(LEASE_TTL.as_millis() as i64)
    .execute(executor)
    .await?;
    Ok(renewed.rows_affected() == 1)
}

fn process_owner() -> Uuid {
    static OWNER: LazyLock<Uuid> = LazyLock::new(Uuid::new_v4);
    *OWNER
}

fn pool_identity(pool: &PgPool) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let options = pool.connect_options();
    let mut pools = pools().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((id, _)) = pools
        .pools
        .iter()
        .find(|(_, registered)| Arc::ptr_eq(&registered.options, &options))
    {
        return *id;
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    pools.pools.insert(
        id,
        RegisteredPool {
            pool: pool.clone(),
            options,
        },
    );
    id
}

struct RegisteredPool {
    pool: PgPool,
    options: Arc<sqlx::postgres::PgConnectOptions>,
}

async fn thread_scope(pool: &PgPool, thread_id: &str) -> Result<OwnedScope, sqlx::Error> {
    let row = sqlx::query_as::<_, (Option<String>, Option<Uuid>)>(
        "SELECT org_id, project_id FROM public.scarlett_threads WHERE id=$1",
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or_else(OwnedScope::default, |(org_id, project_id)| OwnedScope {
        org_id,
        project_id,
    }))
}

async fn run_scope(pool: &PgPool, run_id: &str) -> Result<OwnedScope, sqlx::Error> {
    let row = sqlx::query_as::<_, (Option<String>, Option<Uuid>)>(
        r#"SELECT thread.org_id, thread.project_id
           FROM public.scarlett_workflow_snapshot snapshot
           JOIN public.scarlett_threads thread
             ON thread.id=snapshot.snapshot->>'threadId'
           WHERE snapshot.workflow_name=$1 AND snapshot.run_id=$2"#,
    )
    .bind(scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or_else(OwnedScope::default, |(org_id, project_id)| OwnedScope {
        org_id,
        project_id,
    }))
}

#[cfg(test)]
pub(crate) async fn acquire_foreign(
    pool: &PgPool,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    acquire_as(
        pool,
        Uuid::new_v4(),
        None,
        agent_id,
        resource_id,
        thread_id,
        run_id,
    )
    .await
}

pub(crate) async fn acquire(
    pool: &PgPool,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    acquire_scoped(pool, None, agent_id, resource_id, thread_id, run_id).await
}

pub(crate) async fn acquire_scoped(
    pool: &PgPool,
    scope: Option<(&str, Uuid)>,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    acquire_as(
        pool,
        process_owner(),
        scope,
        agent_id,
        resource_id,
        thread_id,
        run_id,
    )
    .await
}

pub(crate) async fn acquire_scoped_in(
    pool: &PgPool,
    transaction: &mut Transaction<'_, Postgres>,
    scope: (&str, Uuid),
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    acquire_scoped_on(
        &mut **transaction,
        pool,
        process_owner(),
        OwnedScope::new(Some(scope.0), Some(scope.1)),
        agent_id,
        resource_id,
        thread_id,
        run_id,
    )
    .await
}

async fn acquire_as(
    pool: &PgPool,
    process: Uuid,
    scope: Option<(&str, Uuid)>,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    let scope = match scope {
        Some((org_id, project_id)) => OwnedScope::new(Some(org_id), Some(project_id)),
        None => thread_scope(pool, thread_id)
            .await
            .map_err(|_| LeaseError::Database)?,
    };
    let mut connection = pool.acquire().await.map_err(|_| LeaseError::Database)?;
    acquire_scoped_on(
        &mut connection,
        pool,
        process,
        scope,
        agent_id,
        resource_id,
        thread_id,
        run_id,
    )
    .await
}

async fn acquire_scoped_on(
    connection: &mut PgConnection,
    pool: &PgPool,
    process: Uuid,
    scope: OwnedScope,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    let resource_id = resource_id.unwrap_or_default();
    let pool_id = pool_identity(pool);
    let refreshed = sqlx::query_scalar::<_, i64>(
        r#"UPDATE public.scarlett_agent_thread_leases
           SET expires_at=now()+($9::bigint * interval '1 millisecond')
           WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3
             AND owner=$4 AND run_id=$5
             AND org_id IS NOT DISTINCT FROM $6 AND project_id IS NOT DISTINCT FROM $7
             AND expires_at>now() AND NOT abort_requested
           RETURNING fence"#,
    )
    .bind(agent_id)
    .bind(resource_id)
    .bind(thread_id)
    .bind(process)
    .bind(run_id)
    .bind(&scope.org_id)
    .bind(scope.project_id)
    .bind(LEASE_TTL.as_millis() as i64)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|_| LeaseError::Database)?;
    if let Some(fence) = refreshed {
        return Ok(ThreadLease {
            pool: pool.clone(),
            pool_id,
            process,
            scope,
            agent_id: agent_id.to_owned(),
            resource_id: resource_id.to_owned(),
            thread_id: thread_id.to_owned(),
            run_id: run_id.to_owned(),
            fence,
        });
    }
    let row = sqlx::query_as::<_, (Uuid, String, Option<String>, Option<Uuid>, i64)>(
        r#"INSERT INTO public.scarlett_agent_thread_leases
           (org_id,project_id,agent_id,resource_id,thread_id,owner,run_id,fence,expires_at,abort_requested)
           VALUES ($1,$2,$3,$4,$5,$6,$7,1,now()+($8::bigint * interval '1 millisecond'),false)
           ON CONFLICT (org_id,project_id,agent_id,resource_id,thread_id) DO UPDATE SET
             owner=EXCLUDED.owner, run_id=EXCLUDED.run_id,
             fence=public.scarlett_agent_thread_leases.fence+1,
             expires_at=EXCLUDED.expires_at, abort_requested=false
           WHERE public.scarlett_agent_thread_leases.expires_at<=now()
              OR public.scarlett_agent_thread_leases.abort_requested
           RETURNING owner,run_id,org_id,project_id,fence"#,
    )
    .bind(&scope.org_id)
    .bind(scope.project_id)
    .bind(agent_id)
    .bind(resource_id)
    .bind(thread_id)
    .bind(process)
    .bind(run_id)
    .bind(LEASE_TTL.as_millis() as i64)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|_| LeaseError::Database)?;
    match row {
        Some((owner, leased_run, org_id, project_id, fence)) => Ok(ThreadLease {
            pool: pool.clone(),
            pool_id,
            process: owner,
            scope: OwnedScope { org_id, project_id },
            agent_id: agent_id.to_owned(),
            resource_id: resource_id.to_owned(),
            thread_id: thread_id.to_owned(),
            run_id: leased_run,
            fence,
        }),
        None => Err(LeaseError::Conflict),
    }
}

pub(crate) async fn renew_in(
    transaction: &mut Transaction<'_, Postgres>,
    lease: &ThreadLease,
) -> Result<(), sqlx::Error> {
    if renew_on(&mut **transaction, lease).await? {
        Ok(())
    } else {
        Err(sqlx::Error::RowNotFound)
    }
}

pub(crate) async fn request_abort(
    pool: &PgPool,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let scope = thread_scope(pool, thread_id).await?;
    request_abort_in_scope(pool, scope, agent_id, resource_id, thread_id, expected_run_id).await
}

pub(crate) async fn request_abort_scoped(
    pool: &PgPool,
    scope: (&str, Uuid),
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    request_abort_in_scope(
        pool,
        OwnedScope::new(Some(scope.0), Some(scope.1)),
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
    )
    .await
}

async fn request_abort_in_scope(
    pool: &PgPool,
    scope: OwnedScope,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases SET abort_requested=true
           WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3
             AND org_id IS NOT DISTINCT FROM $4 AND project_id IS NOT DISTINCT FROM $5
             AND expires_at>now() AND ($6::text IS NULL OR run_id=$6)"#,
    )
    .bind(agent_id)
    .bind(resource_id.unwrap_or_default())
    .bind(thread_id)
    .bind(&scope.org_id)
    .bind(scope.project_id)
    .bind(expected_run_id)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() == 1)
}

pub(crate) async fn request_abort_run(
    pool: &PgPool,
    agent_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let scope = run_scope(pool, run_id).await?;
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases SET abort_requested=true
           WHERE agent_id=$1 AND run_id=$2 AND expires_at>now()
             AND org_id IS NOT DISTINCT FROM $3 AND project_id IS NOT DISTINCT FROM $4"#,
    )
    .bind(agent_id)
    .bind(run_id)
    .bind(&scope.org_id)
    .bind(scope.project_id)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() > 0)
}

pub(crate) async fn request_abort_run_scoped(
    pool: &PgPool,
    scope: (&str, Uuid),
    agent_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases SET abort_requested=true
           WHERE agent_id=$1 AND run_id=$2 AND expires_at>now()
             AND org_id IS NOT DISTINCT FROM $3 AND project_id IS NOT DISTINCT FROM $4"#,
    )
    .bind(agent_id)
    .bind(run_id)
    .bind(scope.0)
    .bind(scope.1)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() > 0)
}

pub(crate) async fn abort_requested_for_run(
    pool: &PgPool,
    agent_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let requested = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (SELECT 1 FROM public.scarlett_agent_thread_leases
           WHERE agent_id=$1 AND run_id=$2 AND abort_requested)"#,
    )
    .bind(agent_id)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok(requested)
}

pub(crate) async fn close_orphaned(pool: &PgPool, workflow: &str) -> Result<u64, sqlx::Error> {
    let closed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot SET
             snapshot=jsonb_set(snapshot,'{status}','"aborted"'::jsonb),
             "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND snapshot->>'status'='running'
             AND snapshot->>'threadId' IS NOT NULL
             AND "updatedAt" < now()-($2::bigint * interval '1 millisecond')
             AND NOT EXISTS (SELECT 1 FROM public.scarlett_agent_thread_leases lease
               WHERE lease.agent_id=snapshot->>'agentId'
                 AND lease.resource_id=COALESCE(snapshot->>'resourceId','')
                 AND lease.thread_id=snapshot->>'threadId'
                 AND lease.run_id=scarlett_workflow_snapshot.run_id
                 AND lease.expires_at>now() AND NOT lease.abort_requested)"#,
    )
    .bind(workflow)
    .bind(ORPHAN_GRACE.as_millis() as i64)
    .execute(pool)
    .await?;
    Ok(closed.rows_affected())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LeaseKey {
    pool_id: usize,
    org_id: Option<String>,
    project_id: Option<Uuid>,
    agent_id: String,
    resource_id: String,
    thread_id: String,
}

struct TrackedLease {
    lease: ThreadLease,
    cancel: Option<Arc<AtomicBool>>,
    last_ok: tokio::time::Instant,
}

fn tracked() -> &'static Mutex<HashMap<LeaseKey, TrackedLease>> {
    static TRACKED: LazyLock<Mutex<HashMap<LeaseKey, TrackedLease>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    &TRACKED
}

fn key_for(lease: &ThreadLease) -> LeaseKey {
    LeaseKey {
        pool_id: lease.pool_id,
        org_id: lease.scope.org_id.clone(),
        project_id: lease.scope.project_id,
        agent_id: lease.agent_id.clone(),
        resource_id: lease.resource_id.clone(),
        thread_id: lease.thread_id.clone(),
    }
}

pub(crate) struct HeldLease {
    pub(crate) lease: ThreadLease,
    key: LeaseKey,
}

impl HeldLease {
    pub(crate) fn track(lease: ThreadLease, cancel: Option<Arc<AtomicBool>>) -> Self {
        start_guardian(lease.pool_id, &lease.pool);
        let key = key_for(&lease);
        let replaced = tracked()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                key.clone(),
                TrackedLease {
                    lease: lease.clone(),
                    cancel,
                    last_ok: tokio::time::Instant::now(),
                },
            );
        if let Some(replaced) = replaced
            && let Some(cancel) = replaced.cancel
        {
            cancel.store(true, Ordering::Relaxed);
        }
        Self { lease, key }
    }
}

impl Drop for HeldLease {
    fn drop(&mut self) {
        let removed = {
            let mut tracked = tracked()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let current = tracked.get(&self.key).is_some_and(|tracked| {
                tracked.lease.fence == self.lease.fence
                    && tracked.lease.process == self.lease.process
                    && tracked.lease.run_id == self.lease.run_id
            });
            if current {
                tracked.remove(&self.key)
            } else {
                None
            }
        };
        if let Some(removed) = removed
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                if let Err(error) = removed.lease.release().await {
                    tracing::warn!(%error, "Could not release thread lease");
                }
            });
        }
    }
}

#[derive(Default)]
struct Pools {
    pools: HashMap<usize, RegisteredPool>,
    instances: HashMap<usize, usize>,
    guardians: HashMap<usize, Guardian>,
}

struct Guardian {
    spawned: bool,
}

fn pools() -> &'static Mutex<Pools> {
    static POOLS: LazyLock<Mutex<Pools>> = LazyLock::new(|| Mutex::new(Pools::default()));
    &POOLS
}

pub(crate) fn pool_for(instance: usize) -> Option<PgPool> {
    let pools = pools()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let id = pools.instances.get(&instance)?;
    pools.pools.get(id).map(|registered| registered.pool.clone())
}

pub(crate) fn register_pool(instance: usize, pool: &PgPool) {
    let id = pool_identity(pool);
    pools()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .instances
        .insert(instance, id);
    start_guardian(id, pool);
}

fn start_guardian(id: usize, pool: &PgPool) {
    let mut state = pools()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let guardian = state.guardians.entry(id).or_insert_with(|| Guardian { spawned: false });
    if guardian.spawned {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    guardian.spawned = true;
    drop(state);
    runtime.spawn(guardian(id, pool.clone()));
}

async fn guardian(id: usize, pool: PgPool) {
    let mut interval = tokio::time::interval(GUARDIAN_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sweep = tokio::time::interval(SWEEP_INTERVAL);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = interval.tick() => renew_tracked(id).await,
            _ = sweep.tick() => {
                if let Err(error) = close_orphaned(
                    &pool,
                    scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM,
                )
                .await
                {
                    tracing::warn!(%error, "Could not close orphaned agent stream journals");
                }
            },
        }
    }
}

async fn renew_tracked(pool_id: usize) {
    let leases: Vec<(LeaseKey, ThreadLease, Option<Arc<AtomicBool>>)> = tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|(key, _)| key.pool_id == pool_id)
        .map(|(key, tracked)| (key.clone(), tracked.lease.clone(), tracked.cancel.clone()))
        .collect();
    let renewals = leases.into_iter().map(|(key, lease, cancel)| async move {
        let outcome = tokio::time::timeout(RENEW_TIMEOUT, lease.renew()).await;
        (key, lease, cancel, outcome)
    });
    for (key, lease, cancel, outcome) in futures_util::future::join_all(renewals).await {
        let renewed = matches!(&outcome, Ok(Ok(true)));
        let mut lapsed = false;
        {
            let mut tracked = tracked()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let current = tracked.get_mut(&key).filter(|current| {
                current.lease.fence == lease.fence
                    && current.lease.run_id == lease.run_id
                    && current.lease.process == lease.process
            });
            if renewed {
                if let Some(current) = current {
                    current.last_ok = tokio::time::Instant::now();
                }
            } else if let Some(current) = current {
                lapsed = current.last_ok.elapsed() >= RENEW_DEADLINE;
            }
        }
        match outcome {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => cancel_lease(&key, &lease, cancel),
            Ok(Err(error)) => {
                tracing::warn!(%error, "Could not renew thread lease");
                if lapsed {
                    cancel_lease(&key, &lease, cancel);
                }
            }
            Err(_) => {
                tracing::warn!("Thread lease renewal timed out");
                if lapsed {
                    cancel_lease(&key, &lease, cancel);
                }
            }
        }
    }
}

fn cancel_lease(key: &LeaseKey, lease: &ThreadLease, cancel: Option<Arc<AtomicBool>>) {
    if let Some(cancel) = cancel {
        cancel.store(true, Ordering::Relaxed);
    }
    let mut tracked = tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if tracked.get(key).is_some_and(|current| {
        current.lease.fence == lease.fence
            && current.lease.run_id == lease.run_id
            && current.lease.process == lease.process
    }) {
        tracked.remove(key);
    }
}

#[cfg(test)]
pub(crate) async fn renew_tracked_now(pool: &PgPool) {
    let id = pool_identity(pool);
    renew_tracked(id).await;
}

#[cfg(test)]
pub(crate) fn age_last_success(lease: &ThreadLease) {
    let key = key_for(lease);
    if let Some(tracked) = tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_mut(&key)
        && tracked.lease.fence == lease.fence
        && tracked.lease.run_id == lease.run_id
    {
        tracked.last_ok = tokio::time::Instant::now() - RENEW_DEADLINE;
    }
}

#[cfg(test)]
pub(crate) fn tracked_fence(lease: &ThreadLease) -> Option<i64> {
    tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&key_for(lease))
        .map(|tracked| tracked.lease.fence)
}
#[cfg(test)]
mod tests {
    use super::{
        HeldLease, LeaseError, acquire, acquire_scoped, acquire_scoped_in, request_abort,
        request_abort_run_scoped, request_abort_scoped, tracked_fence,
    };
    use replay_db_rs::{ReplayDb, ToolPaths};
    use sqlx::PgPool;
    use std::error::Error;
    use uuid::Uuid;

    type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

    const AGENT: &str = "code";
    const ORG: &str = "lease-org";
    const OTHER_ORG: &str = "other-lease-org";

    async fn fixture() -> TestResult<(ReplayDb, PgPool)> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0482-agent-thread-leases.sql"))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS public.scarlett_threads (\
             id text PRIMARY KEY, org_id text, project_id uuid)",
        )
        .execute(&pool)
        .await?;
        Ok((db, pool))
    }

    async fn seed_thread(
        pool: &PgPool,
        thread_id: &str,
        org_id: &str,
        project_id: Uuid,
    ) -> TestResult {
        sqlx::query(
            "INSERT INTO public.scarlett_threads (id, org_id, project_id) VALUES ($1,$2,$3) \
             ON CONFLICT (id) DO UPDATE SET org_id=EXCLUDED.org_id, project_id=EXCLUDED.project_id",
        )
        .bind(thread_id)
        .bind(org_id)
        .bind(project_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn transactional_scoped_acquire_rolls_back_with_its_snapshot() -> TestResult {
        let (_db, pool) = fixture().await?;
        let project_id = Uuid::new_v4();
        let mut transaction = pool.begin().await?;
        let lease = acquire_scoped_in(
            &pool,
            &mut transaction,
            (ORG, project_id),
            AGENT,
            Some("local"),
            "transactional-thread",
            "transactional-run",
        )
        .await
        .map_err(|_| "transactional lease acquisition failed")?;
        let held = HeldLease::track(lease, None);
        assert!(tracked_fence(&held.lease).is_some());
        transaction.rollback().await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.scarlett_agent_thread_leases WHERE thread_id=$1",
        )
        .bind("transactional-thread")
        .fetch_one(&pool)
        .await?;
        assert_eq!(count, 0);
        Ok(())
    }

    #[tokio::test]
    async fn scoped_acquire_stamps_run_org_and_project_on_lease_row() -> TestResult {
        let (_db, pool) = fixture().await?;
        let project_id = Uuid::new_v4();
        seed_thread(&pool, "scoped-thread", ORG, project_id).await?;
        let mut transaction = pool.begin().await?;
        let transactional = acquire_scoped_in(
            &pool,
            &mut transaction,
            (ORG, project_id),
            AGENT,
            Some("local"),
            "scoped-thread",
            "transactional-committed-run",
        )
        .await
        .map_err(|_| "transactional lease acquisition failed")?;
        transaction.commit().await?;
        assert_eq!(transactional.run_id, "transactional-committed-run");
        let _lease = acquire_scoped(
            &pool,
            Some((ORG, project_id)),
            AGENT,
            Some("local"),
            "scoped-thread",
            "scoped-run",
        )
        .await
        .map_err(|_| "scoped lease acquisition failed")?;
        let row: (Option<String>, Option<Uuid>) = sqlx::query_as(
            "SELECT org_id, project_id FROM public.scarlett_agent_thread_leases \
             WHERE agent_id=$1 AND thread_id=$2 AND run_id=$3",
        )
        .bind(AGENT)
        .bind("scoped-thread")
        .bind("scoped-run")
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, (Some(ORG.to_owned()), Some(project_id)));
        Ok(())
    }

    #[tokio::test]
    async fn same_thread_id_in_two_projects_holds_independent_leases() -> TestResult {
        let (_db, pool) = fixture().await?;
        let first_project = Uuid::new_v4();
        let second_project = Uuid::new_v4();
        seed_thread(&pool, "shared-id", ORG, first_project).await?;
        let _first = acquire_scoped(
            &pool,
            Some((ORG, first_project)),
            AGENT,
            Some("local"),
            "shared-id",
            "first-run",
        )
        .await
        .map_err(|_| "first scoped lease acquisition failed")?;
        let _second = acquire_scoped(
            &pool,
            Some((ORG, second_project)),
            AGENT,
            Some("local"),
            "shared-id",
            "second-run",
        )
        .await
        .map_err(|_| "second project lease was blocked by the first")?;
        let unscoped = acquire(&pool, AGENT, Some("local"), "shared-id", "third-run").await;
        assert!(matches!(unscoped, Err(LeaseError::Conflict)));
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.scarlett_agent_thread_leases WHERE thread_id=$1",
        )
        .bind("shared-id")
        .fetch_one(&pool)
        .await?;
        assert_eq!(count, 2);
        Ok(())
    }

    #[tokio::test]
    async fn scoped_abort_does_not_need_or_fall_back_to_a_thread_row() -> TestResult {
        let (_db, pool) = fixture().await?;
        let first_project = Uuid::new_v4();
        let second_project = Uuid::new_v4();
        let _first = acquire_scoped(
            &pool,
            Some((ORG, first_project)),
            AGENT,
            Some("local"),
            "scoped-abort-shared",
            "scoped-abort-first",
        )
        .await
        .map_err(|_| "first scoped lease acquisition failed")?;
        let _second = acquire_scoped(
            &pool,
            Some((ORG, second_project)),
            AGENT,
            Some("local"),
            "scoped-abort-shared",
            "scoped-abort-second",
        )
        .await
        .map_err(|_| "second scoped lease acquisition failed")?;
        let flagged = request_abort_scoped(
            &pool,
            (ORG, first_project),
            AGENT,
            Some("local"),
            "scoped-abort-shared",
            Some("scoped-abort-first"),
        )
        .await?;
        assert!(flagged);
        let rows: Vec<(String, bool)> = sqlx::query_as(
            "SELECT run_id, abort_requested FROM public.scarlett_agent_thread_leases \
             WHERE thread_id='scoped-abort-shared' ORDER BY run_id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            vec![
                ("scoped-abort-first".to_owned(), true),
                ("scoped-abort-second".to_owned(), false),
            ]
        );
        let foreign = request_abort_scoped(
            &pool,
            (OTHER_ORG, first_project),
            AGENT,
            Some("local"),
            "scoped-abort-shared",
            Some("scoped-abort-first"),
        )
        .await?;
        assert!(!foreign);
        Ok(())
    }

    #[tokio::test]
    async fn scoped_run_abort_flags_only_the_callers_project_run() -> TestResult {
        let (_db, pool) = fixture().await?;
        let first_project = Uuid::new_v4();
        let second_project = Uuid::new_v4();
        let _first = acquire_scoped(
            &pool,
            Some((ORG, first_project)),
            AGENT,
            Some("local"),
            "scoped-run-abort-first-thread",
            "scoped-shared-run",
        )
        .await
        .map_err(|_| "first scoped lease acquisition failed")?;
        let _second = acquire_scoped(
            &pool,
            Some((ORG, second_project)),
            AGENT,
            Some("local"),
            "scoped-run-abort-second-thread",
            "scoped-shared-run",
        )
        .await
        .map_err(|_| "second scoped lease acquisition failed")?;
        let flagged = request_abort_run_scoped(
            &pool,
            (ORG, first_project),
            AGENT,
            "scoped-shared-run",
        )
        .await?;
        assert!(flagged);
        let rows: Vec<(String, bool)> = sqlx::query_as(
            "SELECT thread_id, abort_requested FROM public.scarlett_agent_thread_leases \
             WHERE run_id='scoped-shared-run' ORDER BY thread_id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            vec![
                ("scoped-run-abort-first-thread".to_owned(), true),
                ("scoped-run-abort-second-thread".to_owned(), false),
            ]
        );
        let foreign = request_abort_run_scoped(
            &pool,
            (OTHER_ORG, first_project),
            AGENT,
            "scoped-shared-run",
        )
        .await?;
        assert!(!foreign);
        Ok(())
    }

    #[tokio::test]
    async fn abort_request_only_flags_the_callers_project_lease() -> TestResult {
        let (_db, pool) = fixture().await?;
        let first_project = Uuid::new_v4();
        let second_project = Uuid::new_v4();
        seed_thread(&pool, "abort-shared", ORG, first_project).await?;
        seed_thread(&pool, "abort-shared-other", ORG, second_project).await?;
        let _first = acquire_scoped(
            &pool,
            Some((ORG, first_project)),
            AGENT,
            Some("local"),
            "abort-shared",
            "abort-first-run",
        )
        .await
        .map_err(|_| "first scoped lease acquisition failed")?;
        let _second = acquire_scoped(
            &pool,
            Some((ORG, second_project)),
            AGENT,
            Some("local"),
            "abort-shared-other",
            "abort-second-run",
        )
        .await
        .map_err(|_| "second scoped lease acquisition failed")?;
        let flagged = request_abort(
            &pool,
            AGENT,
            Some("local"),
            "abort-shared",
            Some("abort-first-run"),
        )
        .await?;
        assert!(flagged);
        let rows: Vec<(String, bool)> = sqlx::query_as(
            "SELECT run_id, abort_requested FROM public.scarlett_agent_thread_leases \
             WHERE thread_id IN ('abort-shared','abort-shared-other') ORDER BY run_id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            vec![
                ("abort-first-run".to_owned(), true),
                ("abort-second-run".to_owned(), false),
            ]
        );
        seed_thread(&pool, "abort-shared", OTHER_ORG, first_project).await?;
        let foreign = request_abort(
            &pool,
            AGENT,
            Some("local"),
            "abort-shared",
            Some("abort-first-run"),
        )
        .await?;
        assert!(!foreign);
        Ok(())
    }
}
