#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) const LEASE_TTL: Duration = Duration::from_secs(30);
pub(crate) const ORPHAN_GRACE: Duration = Duration::from_secs(120);
const GUARDIAN_INTERVAL: Duration = Duration::from_secs(5);
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeaseError {
    Conflict,
    Database,
}

#[derive(Clone, Debug)]
pub(crate) struct ThreadLease {
    pool: PgPool,
    pub(crate) process: Uuid,
    pub(crate) agent_id: String,
    pub(crate) resource_id: String,
    pub(crate) thread_id: String,
    pub(crate) run_id: String,
    pub(crate) fence: i64,
}

impl ThreadLease {
    async fn renew(&self) -> Result<bool, sqlx::Error> {
        let renewed = sqlx::query(
            r#"UPDATE public.scarlett_agent_thread_leases SET expires_at=now()+($7::bigint * interval '1 millisecond')
               WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3 AND owner=$4
                 AND run_id=$5 AND fence=$6 AND expires_at>now() AND NOT abort_requested"#,
        )
        .bind(&self.agent_id)
        .bind(&self.resource_id)
        .bind(&self.thread_id)
        .bind(self.process)
        .bind(&self.run_id)
        .bind(self.fence)
        .bind(LEASE_TTL.as_millis() as i64)
        .execute(&self.pool)
        .await?;
        Ok(renewed.rows_affected() == 1)
    }

    async fn release(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"DELETE FROM public.scarlett_agent_thread_leases
               WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3 AND owner=$4
                 AND run_id=$5 AND fence=$6"#,
        )
        .bind(&self.agent_id)
        .bind(&self.resource_id)
        .bind(&self.thread_id)
        .bind(self.process)
        .bind(&self.run_id)
        .bind(self.fence)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn process_owner() -> Uuid {
    static OWNER: LazyLock<Uuid> = LazyLock::new(Uuid::new_v4);
    *OWNER
}

pub(crate) async fn ensure_schema_in(
    connection: &mut PgConnection,
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(include_str!("../../../../migrations/0466-agent-thread-leases.sql"))
        .execute(connection)
        .await?;
    Ok(())
}

async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    ensure_schema_in(&mut connection).await
}

#[cfg(test)]
pub(crate) async fn acquire_foreign(
    pool: &PgPool,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    acquire_as(pool, Uuid::new_v4(), agent_id, resource_id, thread_id, run_id).await
}

pub(crate) async fn acquire(
    pool: &PgPool,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    acquire_as(pool, process_owner(), agent_id, resource_id, thread_id, run_id).await
}

async fn acquire_as(
    pool: &PgPool,
    process: Uuid,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
) -> Result<ThreadLease, LeaseError> {
    let resource_id = resource_id.unwrap_or_default();
    let mut connection = pool.acquire().await.map_err(|_| LeaseError::Database)?;
    ensure_schema_in(&mut connection)
        .await
        .map_err(|_| LeaseError::Database)?;
    let row = sqlx::query_as::<_, (Uuid, String, i64)>(
        r#"INSERT INTO public.scarlett_agent_thread_leases
           (agent_id,resource_id,thread_id,owner,run_id,fence,expires_at,abort_requested)
           VALUES ($1,$2,$3,$4,$5,1,now()+($6::bigint * interval '1 millisecond'),false)
           ON CONFLICT (agent_id,resource_id,thread_id) DO UPDATE SET
             owner=EXCLUDED.owner, run_id=EXCLUDED.run_id,
             fence=public.scarlett_agent_thread_leases.fence+1,
             expires_at=EXCLUDED.expires_at, abort_requested=false
           WHERE public.scarlett_agent_thread_leases.expires_at<=now()
              OR public.scarlett_agent_thread_leases.abort_requested
              OR public.scarlett_agent_thread_leases.owner=EXCLUDED.owner
           RETURNING owner,run_id,fence"#,
    )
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
        Some((owner, leased_run, fence)) => Ok(ThreadLease {
            pool: pool.clone(),
            process: owner,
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
    let renewed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases
           SET expires_at=now()+($7::bigint * interval '1 millisecond')
           WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3 AND owner=$4
             AND run_id=$5 AND fence=$6 AND expires_at>now() AND NOT abort_requested"#,
    )
    .bind(&lease.agent_id)
    .bind(&lease.resource_id)
    .bind(&lease.thread_id)
    .bind(lease.process)
    .bind(&lease.run_id)
    .bind(lease.fence)
    .bind(LEASE_TTL.as_millis() as i64)
    .execute(&mut **transaction)
    .await?;
    if renewed.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

pub(crate) async fn request_abort(
    pool: &PgPool,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    ensure_schema(pool).await?;
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases SET abort_requested=true
           WHERE agent_id=$1 AND resource_id=$2 AND thread_id=$3 AND expires_at>now()
             AND ($4::text IS NULL OR run_id=$4)"#,
    )
    .bind(agent_id)
    .bind(resource_id.unwrap_or_default())
    .bind(thread_id)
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
    ensure_schema(pool).await?;
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases SET abort_requested=true
           WHERE agent_id=$1 AND run_id=$2 AND expires_at>now()"#,
    )
    .bind(agent_id)
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() > 0)
}

pub(crate) async fn close_orphaned(
    pool: &PgPool,
    workflow: &str,
) -> Result<u64, sqlx::Error> {
    ensure_schema(pool).await?;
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
    agent_id: String,
    resource_id: String,
    thread_id: String,
}

struct TrackedLease {
    lease: ThreadLease,
    cancel: Option<Arc<AtomicBool>>,
}

fn tracked() -> &'static Mutex<HashMap<LeaseKey, TrackedLease>> {
    static TRACKED: LazyLock<Mutex<HashMap<LeaseKey, TrackedLease>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    &TRACKED
}

fn key_for(lease: &ThreadLease) -> LeaseKey {
    LeaseKey {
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
        start_guardian();
        let key = key_for(&lease);
        let replaced = tracked()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                key.clone(),
                TrackedLease {
                    lease: lease.clone(),
                    cancel,
                },
            );
        if let Some(replaced) = replaced
            && let Some(cancel) = replaced.cancel
        {
            cancel.store(true, Ordering::Relaxed);
        }
        Self {
            lease,
            key,
        }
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
    pools: HashMap<usize, PgPool>,
}

fn pools() -> &'static Mutex<Pools> {
    static POOLS: LazyLock<Mutex<Pools>> = LazyLock::new(|| Mutex::new(Pools::default()));
    &POOLS
}

pub(crate) fn pool_for(instance: usize) -> Option<PgPool> {
    pools()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pools
        .get(&instance)
        .cloned()
}

pub(crate) fn register_pool(instance: usize, pool: &PgPool) {
    pools()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pools
        .insert(instance, pool.clone());
    start_guardian();
}

static GUARDIAN_STARTED: AtomicBool = AtomicBool::new(false);

fn start_guardian() {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if !GUARDIAN_STARTED.swap(true, Ordering::AcqRel) {
        runtime.spawn(guardian());
    }
}

async fn guardian() {
    let mut interval = tokio::time::interval(GUARDIAN_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sweep = tokio::time::interval(SWEEP_INTERVAL);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = interval.tick() => renew_tracked().await,
            _ = sweep.tick() => sweep_orphans().await,
        }
    }
}

async fn sweep_orphans() {
    let mut pools: Vec<PgPool> = pools()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pools
        .values()
        .cloned()
        .collect();
    pools.extend(
        tracked()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .map(|tracked| tracked.lease.pool.clone()),
    );
    for pool in pools {
        if let Err(error) = close_orphaned(
            &pool,
            scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM,
        )
        .await
        {
            tracing::warn!(%error, "Could not close orphaned agent stream journals");
        }
    }
}

async fn renew_tracked() {
    let leases: Vec<(LeaseKey, ThreadLease, Option<Arc<AtomicBool>>)> = tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .map(|(key, tracked)| (key.clone(), tracked.lease.clone(), tracked.cancel.clone()))
        .collect();
    for (key, lease, cancel) in leases {
        match lease.renew().await {
            Ok(true) => {}
            Ok(false) => {
                if let Some(cancel) = cancel {
                    cancel.store(true, Ordering::Relaxed);
                }
                let mut tracked = tracked()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if tracked.get(&key).is_some_and(|current| {
                    current.lease.fence == lease.fence
                        && current.lease.run_id == lease.run_id
                }) {
                    tracked.remove(&key);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "Could not renew thread lease");
            }
        }
    }
}
