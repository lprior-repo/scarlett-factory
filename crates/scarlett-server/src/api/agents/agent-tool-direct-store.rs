use serde_json::{Value, json};
use sqlx::PgPool;

use super::StoredScope;

const JOURNAL: &str = "direct-agent-tool-call";

pub(super) struct Call<'a> {
    pub scope: &'a StoredScope,
    pub agent: &'a str,
    pub id: &'a str,
}

impl Call<'_> {
    pub fn run_id(&self) -> String {
        let scope = self.scope;
        let key = json!([scope.org_id(), scope.project_key(), scope.user_id(), self.agent, self.id]);
        format!("direct-tool-{}", blake3::hash(key.to_string().as_bytes()).to_hex())
    }

    pub async fn read(&self, pool: &PgPool) -> Result<Option<Value>, sqlx::Error> {
        sqlx::query_scalar("SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
            .bind(JOURNAL).bind(self.run_id()).bind(self.scope.project_key()).fetch_optional(pool).await
    }

    pub async fn register(
        &self, pool: &PgPool, input: &str, target: &str, approval: bool,
    ) -> Result<bool, sqlx::Error> {
        let snapshot = json!({"input":input,"target":target,"status":if approval {"pending"} else {"started"}});
        let inserted = sqlx::query(r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,project_id,snapshot,"createdAt","updatedAt") VALUES ($1,$2,$3,$4,now(),now())
            ON CONFLICT (workflow_name,run_id) DO NOTHING"#)
            .bind(JOURNAL).bind(self.run_id()).bind(self.scope.project_key()).bind(snapshot).execute(pool).await?;
        Ok(inserted.rows_affected() == 1)
    }

    pub async fn advance(
        &self, pool: &PgPool, expected: &str, patch: Value,
    ) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query(r#"UPDATE public.scarlett_workflow_snapshot
            SET snapshot=snapshot || $5,"updatedAt"=now(),"updatedAtZ"=now()
            WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3 AND snapshot->>'status'=$4"#)
            .bind(JOURNAL).bind(self.run_id()).bind(self.scope.project_key()).bind(expected).bind(patch).execute(pool).await?;
        Ok(changed.rows_affected() == 1)
    }
}

pub(super) fn fingerprint(value: &Value) -> String {
    let mut canonical = value.clone();
    canonical.sort_all_objects();
    blake3::hash(canonical.to_string().as_bytes()).to_hex().to_string()
}

pub(in crate::units) async fn decide(
    pool: &PgPool,
    scope: &StoredScope,
    agent: &str,
    run_id: &str,
    call_id: &str,
    approved: bool,
) -> Result<bool, sqlx::Error> {
    let call = Call { scope, agent, id: call_id };
    if call.run_id() != run_id {
        return Ok(false);
    }
    let decision = if approved {
        json!({"status":"approved", "approvalId":uuid::Uuid::new_v4()})
    } else {
        json!({"status":"declined"})
    };
    call.advance(pool, "pending", decision).await
}
