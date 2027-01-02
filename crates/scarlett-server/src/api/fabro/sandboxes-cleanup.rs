use std::sync::Arc;
use std::time::Duration;

use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::fabro_sandboxes::PortError;
use super::fabro_sandboxes_driver::{DriverProviders, RemoteProvider, RemoteRecord};
use crate::units::parity::ProjectScope;

const CLAIM_BATCH: i64 = 1;
const CLAIM_STALE_SECS: f64 = 90.0;
const MAX_RETRY_SECS: u64 = 3600;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CleanupOutcome {
    Complete,
    Pending,
}

#[derive(Clone, Debug)]
struct Claimed {
    record: RemoteRecord,
    token: Uuid,
    retry_count: i32,
}

#[derive(Clone)]
pub(crate) struct RemoteCleanup {
    pool: PgPool,
    drivers: DriverProviders,
}

impl RemoteCleanup {
    pub(crate) fn new(pool: PgPool, drivers: DriverProviders) -> Self {
        Self { pool, drivers }
    }

    pub(crate) async fn request(
        tx: &mut Transaction<'_, Postgres>,
        scope: &scarlett_runtime::api_runs::Scope,
        run_id: Uuid,
    ) -> Result<(), scarlett_runtime::api_runs::ApiRunError> {
        let project_id = Uuid::parse_str(scope.project())
            .map_err(|_| scarlett_runtime::api_runs::ApiRunError::Invalid("project"))?;
        sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET delete_requested_at=COALESCE(delete_requested_at,now()),
                 next_attempt_at=COALESCE(next_attempt_at,now()),
                 cleanup_error=NULL
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND deleted_at IS NULL",
        )
        .bind(scope.org())
        .bind(project_id)
        .bind(run_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub(crate) async fn process_run(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
    ) -> Result<CleanupOutcome, PortError> {
        let claimed = self
            .claim(Some((scope, run_id)), false)
            .await
            .map_err(|_| PortError::Provider("sandbox cleanup claim failed".into()))?;
        let outcome = self.process_claimed(claimed).await?;
        if outcome == CleanupOutcome::Complete && self.has_pending(scope, run_id).await? {
            Ok(CleanupOutcome::Pending)
        } else {
            Ok(outcome)
        }
    }

    async fn has_pending(&self, scope: &ProjectScope, run_id: Uuid) -> Result<bool, PortError> {
        sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM public.scarlett_remote_sandboxes
                 WHERE org_id=$1 AND project_id=$2 AND run_id=$3
                   AND deleted_at IS NULL AND delete_requested_at IS NOT NULL
             )",
        )
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| PortError::Provider("sandbox cleanup status query failed".into()))
    }

    pub(crate) async fn process_due(&self) -> Result<CleanupOutcome, PortError> {
        let claimed = self
            .claim(None, true)
            .await
            .map_err(|_| PortError::Provider("sandbox cleanup claim failed".into()))?;
        if claimed.is_empty() {
            return Ok(CleanupOutcome::Pending);
        }
        self.process_claimed(claimed).await
    }

    async fn claim(
        &self,
        run: Option<(&ProjectScope, Uuid)>,
        due_only: bool,
    ) -> Result<Vec<Claimed>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let rows = if let Some((scope, run_id)) = run {
            sqlx::query(
                "SELECT provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot,retry_count
                 FROM public.scarlett_remote_sandboxes
                 WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL
                   AND (claimed_at IS NULL OR claimed_at<now()-make_interval(secs=>$4::double precision))
                   AND org_id=$1 AND project_id=$2 AND run_id=$3
                ORDER BY created_at,native_id LIMIT 1 FOR UPDATE SKIP LOCKED",
            )
            .bind(scope.org_id())
            .bind(scope.project_id())
            .bind(run_id)
            .bind(CLAIM_STALE_SECS)
            .fetch_all(&mut *tx)
            .await?
        } else {
            let due = if due_only {
                "AND (next_attempt_at IS NULL OR next_attempt_at<=now())"
            } else {
                ""
            };
            let sql = format!(
                "SELECT provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot,retry_count
                 FROM public.scarlett_remote_sandboxes
                 WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL
                   AND (claimed_at IS NULL OR claimed_at<now()-make_interval(secs=>$1::double precision)) {due}
                 ORDER BY created_at,native_id LIMIT {CLAIM_BATCH} FOR UPDATE SKIP LOCKED"
            );
            sqlx::query(&sql)
                .bind(CLAIM_STALE_SECS)
                .fetch_all(&mut *tx)
                .await?
        };
        let mut claimed = Vec::with_capacity(rows.len());
        for row in rows {
            let token = Uuid::new_v4();
            let provider: String = row.try_get("provider")?;
            let retry_count: i32 = row.try_get("retry_count")?;
            let record = RemoteRecord {
                provider: parse_provider(&provider)?,
                native_id: row.try_get("native_id")?,
                org_id: row.try_get("org_id")?,
                project_id: row.try_get("project_id")?,
                run_id: row.try_get("run_id")?,
                working_directory: row.try_get("working_directory")?,
                image: row.try_get("image")?,
                snapshot: row.try_get("snapshot")?,
            };
            sqlx::query(
                "UPDATE public.scarlett_remote_sandboxes
                 SET claimed_at=now(),claim_token=$1
                 WHERE provider=$2 AND native_id=$3",
            )
            .bind(token)
            .bind(record.provider.as_str())
            .bind(&record.native_id)
            .execute(&mut *tx)
            .await?;
            claimed.push(Claimed {
                record,
                token,
                retry_count,
            });
        }
        tx.commit().await?;
        Ok(claimed)
    }

    async fn process_claimed(&self, claimed: Vec<Claimed>) -> Result<CleanupOutcome, PortError> {
        let mut outcome = CleanupOutcome::Complete;
        for claimed in claimed {
            let scope = ProjectScope::new(&claimed.record.org_id, claimed.record.project_id);
            let result = self.drivers.delete(&scope, &claimed.record).await;
            match result {
                Ok(()) => self.complete(&claimed).await?,
                Err(_) => {
                    outcome = CleanupOutcome::Pending;
                    self.retry(&claimed).await?;
                }
            }
        }
        Ok(outcome)
    }

    async fn complete(&self, claimed: &Claimed) -> Result<(), PortError> {
        sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET deleted_at=now(),claimed_at=NULL,claim_token=NULL,cleanup_error=NULL,
                 next_attempt_at=NULL
             WHERE provider=$1 AND native_id=$2 AND claim_token=$3 AND deleted_at IS NULL",
        )
        .bind(claimed.record.provider.as_str())
        .bind(&claimed.record.native_id)
        .bind(claimed.token)
        .execute(&self.pool)
        .await
        .map_err(|_| PortError::Provider("sandbox cleanup completion failed".into()))?;
        Ok(())
    }

    async fn retry(&self, claimed: &Claimed) -> Result<(), PortError> {
        sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET claimed_at=NULL,claim_token=NULL,retry_count=retry_count+1,
                 cleanup_error=$4,
                 next_attempt_at=now()+make_interval(secs=>$5::double precision)
             WHERE provider=$1 AND native_id=$2 AND claim_token=$3 AND deleted_at IS NULL",
        )
        .bind(claimed.record.provider.as_str())
        .bind(&claimed.record.native_id)
        .bind(claimed.token)
        .bind("remote sandbox deletion failed")
        .bind(retry_delay(claimed.retry_count))
        .execute(&self.pool)
        .await
        .map_err(|_| PortError::Provider("sandbox cleanup retry scheduling failed".into()))?;
        Ok(())
    }

    pub(crate) async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stop.changed() => {
                    if *stop.borrow() {
                        return;
                    }
                }
                _ = interval.tick() => {
                    loop {
                        match self.process_due().await {
                            Ok(CleanupOutcome::Complete) => continue,
                            Ok(CleanupOutcome::Pending) | Err(_) => break,
                        }
                    }
                }
            }
        }
    }
}

fn retry_delay(retry_count: i32) -> f64 {
    let exponent = u32::try_from(retry_count).unwrap_or(u32::MAX).min(16);
    (5_i64
        .saturating_mul(1_i64 << exponent)
        .min(MAX_RETRY_SECS as i64)) as f64
}

fn parse_provider(value: &str) -> Result<RemoteProvider, sqlx::Error> {
    match value {
        "docker" => Ok(RemoteProvider::Docker),
        "daytona" => Ok(RemoteProvider::Daytona),
        _ => Err(sqlx::Error::Decode("invalid remote provider".into())),
    }
}
