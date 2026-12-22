use crate::pg::factory_dispatch_leases::{
    LeaseIdentity, PendingClaimUpdate, PendingStartFailure, begin_claim_transaction,
    complete_pending_start, fail_pending_start, update_pending_claim,
};
use crate::run_start::pending_start::{
    ActiveBinding, PendingFailure, PendingStart, PendingStartStore,
};
use crate::run_start::session::RunBinding;
use scarlett_core::contracts::factory_dispatch_errors::{
    FailureCode, is_terminal_failure, retry_at_ms,
};
use sqlx::PgPool;

use crate::dispatcher::effects::SystemClock;

#[derive(Clone, Debug)]
pub struct PgPendingStartStore {
    pub pool: PgPool,
    pub owner_id: String,
}

impl PgPendingStartStore {
    pub async fn defer(
        &self,
        record: &PendingStart,
        available_at_ms: i64,
    ) -> Result<bool, sqlx::Error> {
        self.update_claim(
            record,
            PendingClaimUpdate::Defer {
                until_ms: available_at_ms,
            },
        )
        .await
    }

    pub async fn renew(&self, record: &PendingStart, until_ms: i64) -> Result<bool, sqlx::Error> {
        self.update_claim(record, PendingClaimUpdate::Renew { until_ms })
            .await
    }

    pub async fn complete_claim(&self, record: &PendingStart) -> Result<bool, sqlx::Error> {
        self.update_claim(record, PendingClaimUpdate::Complete)
            .await
    }

    async fn update_claim(
        &self,
        record: &PendingStart,
        update: PendingClaimUpdate<'_>,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = begin_claim_transaction(&self.pool).await?;
        let updated = update_pending_claim(
            &mut tx,
            identity(self, record),
            &record.binding_id,
            record.attempts,
            update,
        )
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    pub async fn settle_failure(
        &self,
        record: &PendingStart,
        error: &crate::run_start::StartError,
        now_ms: i64,
    ) -> Result<bool, crate::run_start::StartError> {
        let code = match error {
            crate::run_start::StartError::Failed { code, .. } => *code,
            crate::run_start::StartError::Unknown(_) => FailureCode::Unknown,
            crate::run_start::StartError::Stopped => return Ok(false),
        };
        self.update_claim(
            record,
            PendingClaimUpdate::Fail {
                terminal: is_terminal_failure(record.attempts, code),
                retry_at_ms: retry_at_ms(now_ms, record.attempts),
                run_attempt: record.attempts,
                failure_code: code.as_str(),
                last_error: code.metadata().label,
            },
        )
        .await
        .map_err(|error| crate::run_start::StartError::unknown(error.to_string()))
    }
}

#[derive(sqlx::FromRow)]
struct BindingRow {
    id: String,
    org_id: String,
    factory_project_id: String,
    work_item_id: String,
    role: String,
    thread_id: String,
    resource_id: String,
    session_id: String,
}

#[derive(sqlx::FromRow)]
struct CardRow {
    sessions: serde_json::Value,
    title: Option<String>,
}

fn identity<'a>(store: &'a PgPendingStartStore, record: &'a PendingStart) -> LeaseIdentity<'a> {
    LeaseIdentity {
        id: &record.id,
        org_id: &record.org_id,
        factory_project_id: &record.factory_project_id,
        owner_id: &store.owner_id,
    }
}

impl PendingStartStore for PgPendingStartStore {
    async fn active_binding(
        &mut self,
        record: &PendingStart,
    ) -> Result<Option<ActiveBinding>, crate::run_start::StartError> {
        let binding = sqlx::query_as::<_, BindingRow>(
            "SELECT id::text AS id, org_id, factory_project_id, work_item_id, role, \
             thread_id, resource_id, session_id \
             FROM factory_run_bindings \
             WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3 \
               AND status = 'active'",
        )
        .bind(&record.binding_id)
        .bind(&record.org_id)
        .bind(&record.factory_project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| crate::run_start::StartError::unknown(error.to_string()))?;
        let Some(binding) = binding else {
            return Ok(None);
        };
        let card = sqlx::query_as::<_, CardRow>(
            "SELECT b.sessions, w.title \
             FROM factory_board_items b \
             LEFT JOIN factory_work_items w \
                 ON w.id::text = b.work_item_id AND w.org_id = b.org_id \
                    AND w.factory_project_id = b.factory_project_id \
             WHERE b.id::text = $1 AND b.org_id = $2 AND b.factory_project_id = $3 \
             LIMIT 1",
        )
        .bind(&binding.work_item_id)
        .bind(&binding.org_id)
        .bind(&binding.factory_project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| crate::run_start::StartError::unknown(error.to_string()))?;
        let (title, started_by) = match card {
            Some(card) => {
                let Some(session) = card.sessions.get(&binding.role) else {
                    return Ok(None);
                };
                if session.get("sessionId").and_then(serde_json::Value::as_str)
                    != Some(binding.session_id.as_str())
                {
                    return Ok(None);
                }
                let started_by = session
                    .get("startedBy")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                (card.title, started_by)
            }
            None => (None, None),
        };
        Ok(Some(ActiveBinding {
            run: RunBinding {
                id: binding.id,
                thread_id: binding.thread_id,
                session_id: binding.session_id,
                resource_id: binding.resource_id,
            },
            org_id: binding.org_id,
            factory_project_id: binding.factory_project_id,
            work_item_id: binding.work_item_id,
            role: binding.role,
            title,
            started_by,
        }))
    }

    async fn auto_approved_tool(
        &mut self,
        _binding: &ActiveBinding,
    ) -> Result<Option<String>, crate::run_start::StartError> {
        Ok(None)
    }

    fn take_renewal_failure(&mut self) -> Option<String> {
        None
    }

    async fn complete(
        &mut self,
        record: &PendingStart,
    ) -> Result<bool, crate::run_start::StartError> {
        let row = complete_pending_start(&self.pool, identity(self, record), SystemClock::now_ms())
            .await
            .map_err(|error| crate::run_start::StartError::unknown(error.to_string()))?;
        Ok(row.is_some())
    }

    async fn fail(
        &mut self,
        record: &PendingStart,
        failure: PendingFailure,
    ) -> Result<(), crate::run_start::StartError> {
        let settled = fail_pending_start(
            &self.pool,
            identity(self, record),
            PendingStartFailure {
                terminal: failure.terminal,
                available_at_ms: failure.available_at_ms,
                failure_code: FailureCode::RunFailed.as_str(),
                last_error: "Agent run ended in error",
                now_ms: SystemClock::now_ms(),
            },
        )
        .await
        .map_err(|error| crate::run_start::StartError::unknown(error.to_string()))?;
        match settled {
            Some(_) => Ok(()),
            None => Err(crate::run_start::StartError::unknown(
                "Factory kickoff lease was lost before the failure could be recorded.",
            )),
        }
    }
}
