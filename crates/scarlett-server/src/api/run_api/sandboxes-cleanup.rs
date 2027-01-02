use std::sync::Arc;
use std::time::Duration;

use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::run_api_sandboxes::PortError;
use super::run_api_sandboxes_driver::{DriverProviders, RemoteProvider};
use super::run_api_sandboxes_provision::{sandbox_reference, sweep_abandoned};
use crate::units::contract::ProjectScope;

const CLAIM_BATCH: i64 = 64;
const CLAIM_STALE_SECS: f64 = 90.0;
const MAX_RETRY_SECS: u64 = 3600;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CleanupOutcome {
    Complete,
    Pending,
}

#[derive(Clone, Debug)]
struct Claimed {
    id: Uuid,
    provider: RemoteProvider,
    native_id: Option<String>,
    org_id: String,
    project_id: Uuid,
    token: Uuid,
    retry_count: i32,
}

impl Claimed {
    fn scope(&self) -> ProjectScope {
        ProjectScope::new(&self.org_id, self.project_id)
    }

    fn reference(&self) -> String {
        sandbox_reference(self.id, self.native_id.as_deref())
    }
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
            .claim(Some((scope, run_id)))
            .await
            .map_err(|_| PortError::Provider("sandbox cleanup claim failed".into()))?;
        if claimed.is_empty() {
            return Ok(CleanupOutcome::Complete);
        }
        if self.process_claimed(claimed).await? {
            Ok(CleanupOutcome::Complete)
        } else {
            Ok(CleanupOutcome::Pending)
        }
    }

    pub(crate) async fn process_due(&self) -> Result<CleanupOutcome, PortError> {
        sweep_abandoned(&self.pool)
            .await
            .map_err(|_| PortError::Provider("sandbox provisioning sweep failed".into()))?;
        let claimed = self
            .claim(None)
            .await
            .map_err(|_| PortError::Provider("sandbox cleanup claim failed".into()))?;
        if claimed.is_empty() {
            return Ok(CleanupOutcome::Pending);
        }
        self.process_claimed(claimed).await?;
        Ok(CleanupOutcome::Complete)
    }

    async fn claim(&self, run: Option<(&ProjectScope, Uuid)>) -> Result<Vec<Claimed>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let rows = match run {
            Some((scope, run_id)) => {
                sqlx::query(CLAIM_FOR_RUN)
                    .bind(scope.org_id())
                    .bind(scope.project_id())
                    .bind(run_id)
                    .bind(CLAIM_STALE_SECS)
                    .fetch_all(&mut *tx)
                    .await?
            }
            None => {
                sqlx::query(&format!("{CLAIM_DUE} LIMIT {CLAIM_BATCH}"))
                    .bind(CLAIM_STALE_SECS)
                    .fetch_all(&mut *tx)
                    .await?
            }
        };
        let mut claimed = Vec::with_capacity(rows.len());
        for row in &rows {
            claimed.push(decode_claimed(row)?);
        }
        for claimed_row in &claimed {
            sqlx::query(
                "UPDATE public.scarlett_remote_sandboxes
                 SET claimed_at=now(),claim_token=$2
                 WHERE id=$1 AND deleted_at IS NULL",
            )
            .bind(claimed_row.id)
            .bind(claimed_row.token)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(claimed)
    }

    async fn process_claimed(&self, claimed: Vec<Claimed>) -> Result<bool, PortError> {
        let mut complete = true;
        for claimed_row in &claimed {
            let result = self
                .drivers
                .delete(
                    &claimed_row.scope(),
                    claimed_row.provider,
                    &claimed_row.reference(),
                )
                .await;
            match result {
                Ok(()) => self.complete(claimed_row).await?,
                Err(error) => {
                    tracing::warn!(%error, sandbox = %claimed_row.id, "sandbox cleanup failed");
                    complete = false;
                    self.retry(claimed_row).await?;
                }
            }
        }
        Ok(complete)
    }

    async fn complete(&self, claimed: &Claimed) -> Result<(), PortError> {
        sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET deleted_at=now(),claimed_at=NULL,claim_token=NULL,cleanup_error=NULL,
                 next_attempt_at=NULL,provisioning_claimed_at=NULL,provisioning_token=NULL
             WHERE id=$1 AND claim_token=$2 AND deleted_at IS NULL",
        )
        .bind(claimed.id)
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
                 provisioning_claimed_at=NULL,provisioning_token=NULL,
                 cleanup_error=$3,
                 next_attempt_at=now()+make_interval(secs=>$4::double precision)
             WHERE id=$1 AND claim_token=$2 AND deleted_at IS NULL",
        )
        .bind(claimed.id)
        .bind(claimed.token)
        .bind("remote sandbox deletion failed")
        .bind(retry_delay(claimed.retry_count))
        .execute(&self.pool)
        .await
        .map_err(|_| PortError::Provider("sandbox cleanup retry scheduling failed".into()))?;
        Ok(())
    }

    pub(crate) async fn run(self: Arc<Self>, stop: tokio::sync::watch::Receiver<bool>) {
        cleanup_loop(stop, || self.process_due()).await;
    }
}

async fn cleanup_loop<F: Future<Output = Result<CleanupOutcome, PortError>>>(
    mut stop: tokio::sync::watch::Receiver<bool>,
    mut process: impl FnMut() -> F,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|done| *done) => return,
            _ = interval.tick() => {}
        }
        for _ in 0..CLAIM_BATCH {
            let result = tokio::select! {
                biased;
                _ = stop.wait_for(|done| *done) => return,
                result = async { process().await } => result,
            };
            match result {
                Ok(CleanupOutcome::Complete) => {}
                Ok(CleanupOutcome::Pending) => break,
                Err(error) => {
                    tracing::error!(%error, "Remote sandbox cleanup pass failed");
                    break;
                }
            }
        }
    }
}

const CLAIM_FOR_RUN: &str = "SELECT id,provider,native_id,org_id,project_id,retry_count
     FROM public.scarlett_remote_sandboxes
     WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL
       AND (claimed_at IS NULL OR claimed_at<now()-make_interval(secs=>$4::double precision))
       AND org_id=$1 AND project_id=$2 AND run_id=$3
     ORDER BY created_at,id
     FOR UPDATE SKIP LOCKED";

const CLAIM_DUE: &str = "SELECT id,provider,native_id,org_id,project_id,retry_count
     FROM public.scarlett_remote_sandboxes
     WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL
       AND (claimed_at IS NULL OR claimed_at<now()-make_interval(secs=>$1::double precision))
       AND (next_attempt_at IS NULL OR next_attempt_at<=now())
     ORDER BY created_at,id
     FOR UPDATE SKIP LOCKED";

fn decode_claimed(row: &sqlx::postgres::PgRow) -> Result<Claimed, sqlx::Error> {
    let provider: String = row.try_get("provider")?;
    Ok(Claimed {
        id: row.try_get("id")?,
        provider: RemoteProvider::parse(&provider)
            .ok_or_else(|| sqlx::Error::Decode("invalid remote provider".into()))?,
        native_id: row.try_get("native_id")?,
        org_id: row.try_get("org_id")?,
        project_id: row.try_get("project_id")?,
        token: Uuid::new_v4(),
        retry_count: row.try_get("retry_count")?,
    })
}

fn retry_delay(retry_count: i32) -> f64 {
    let exponent = u32::try_from(retry_count).unwrap_or(u32::MAX).min(16);
    (5_i64
        .saturating_mul(1_i64 << exponent)
        .min(MAX_RETRY_SECS as i64)) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_grows_and_is_capped() {
        assert_eq!(retry_delay(0), 5.0);
        assert_eq!(retry_delay(1), 10.0);
        assert_eq!(retry_delay(-1), MAX_RETRY_SECS as f64);
        assert_eq!(retry_delay(i32::MAX), MAX_RETRY_SECS as f64);
    }

    #[tokio::test(start_paused = true)]
    async fn cleanup_retries_failed_pass_and_stops_between_ready_batches() {
        let (stop, rx) = tokio::sync::watch::channel(false);
        let mut attempts = 0;
        let start = tokio::time::Instant::now();
        cleanup_loop(rx, || {
            attempts += 1;
            if attempts == 1 {
                return std::future::ready(Err(PortError::Provider("offline".into())));
            }
            stop.send_replace(true);
            std::future::ready(Ok(CleanupOutcome::Complete))
        }).await;
        assert_eq!(attempts, 2);
        assert!(start.elapsed() >= Duration::from_secs(5));
    }

    #[test]
    fn cleanup_reference_prefers_the_native_id() {
        let id = Uuid::new_v4();
        let claimed = Claimed {
            id,
            provider: RemoteProvider::Docker,
            native_id: Some("native".to_string()),
            org_id: "org".to_string(),
            project_id: Uuid::new_v4(),
            token: Uuid::new_v4(),
            retry_count: 0,
        };
        assert_eq!(claimed.reference(), "native");
        let without_native = Claimed {
            native_id: None,
            ..claimed
        };
        assert_eq!(without_native.reference(), sandbox_reference(id, None));
    }
}
