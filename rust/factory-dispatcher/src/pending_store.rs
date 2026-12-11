use factory_run_start::pending_start::{
    ActiveBinding, PendingFailure, PendingStart, PendingStartStore,
};
use factory_run_start::session::RunBinding;
use mastra_pg::factory_dispatch_leases::{
    LeaseIdentity, PendingStartFailure, complete_pending_start, fail_pending_start,
};
use sqlx::PgPool;

use crate::effects::SystemClock;

#[derive(Clone, Debug)]
pub struct PgPendingStartStore {
    pub pool: PgPool,
    pub owner_id: String,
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
    ) -> Result<Option<ActiveBinding>, factory_run_start::StartError> {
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
        .map_err(|error| factory_run_start::StartError::unknown(error.to_string()))?;
        let Some(binding) = binding else {
            return Ok(None);
        };
        let card = sqlx::query_as::<_, CardRow>(
            "SELECT b.sessions, w.title \
             FROM factory_board_items b \
             LEFT JOIN factory_work_items w \
                 ON w.id::text = b.work_item_id AND w.org_id = b.org_id \
             WHERE b.work_item_id = $1 AND b.org_id = $2 \
             LIMIT 1",
        )
        .bind(&binding.work_item_id)
        .bind(&binding.org_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| factory_run_start::StartError::unknown(error.to_string()))?;
        let (title, started_by) = match card {
            Some(card) => {
                let started_by = card
                    .sessions
                    .get(&binding.role)
                    .and_then(|session| session.get("startedBy"))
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
    ) -> Result<Option<String>, factory_run_start::StartError> {
        Ok(None)
    }

    fn take_renewal_failure(&mut self) -> Option<String> {
        None
    }

    async fn complete(
        &mut self,
        record: &PendingStart,
    ) -> Result<bool, factory_run_start::StartError> {
        let row = complete_pending_start(&self.pool, identity(self, record), SystemClock::now_ms())
            .await
            .map_err(|error| factory_run_start::StartError::unknown(error.to_string()))?;
        Ok(row.is_some())
    }

    async fn fail(
        &mut self,
        record: &PendingStart,
        failure: PendingFailure,
    ) -> Result<(), factory_run_start::StartError> {
        fail_pending_start(
            &self.pool,
            identity(self, record),
            PendingStartFailure {
                terminal: failure.terminal,
                available_at_ms: failure.available_at_ms,
                now_ms: SystemClock::now_ms(),
            },
        )
        .await
        .map_err(|error| factory_run_start::StartError::unknown(error.to_string()))?;
        Ok(())
    }
}
