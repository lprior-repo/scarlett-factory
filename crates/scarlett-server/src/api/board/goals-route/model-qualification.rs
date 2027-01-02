use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Semaphore;
use crate::units::{ProjectReads, agent_controller::ControllerTurnRuntime, contract::ProjectScope,
    contract::agent_api::stored_scope::StoredScope, datasets::managed};

const MAX_CHECKS: usize = 8;
const MAX_CHECK_BYTES: usize = 16_384;
static ACTIVE: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Qualification {
    role: String,
    tier: String,
    dataset_id: String,
    provider: String,
    model: String,
}

#[derive(sqlx::FromRow)]
struct Check { id: String, input: Value, expected: Option<String>, request_context: Option<Value> }

impl Qualification {
    fn valid(&self) -> bool {
        [&self.role, &self.dataset_id, &self.provider, &self.model].into_iter()
            .all(|name| !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control))
            && !self.provider.contains('/') && matches!(self.tier.as_str(), "auto" | "sol_low" | "local_gpu" | "mid" | "smart")
    }
}

pub(super) async fn qualify(storage: &ProjectReads, scope: &ProjectScope, owner: &str, runtime: Option<Arc<ControllerTurnRuntime>>,
    headers: &HeaderMap, body: Qualification) -> Response {
    let fail = |status, message| super::native_json(status, json!({"error":message}), headers);
    if !body.valid() { return fail(StatusCode::BAD_REQUEST, "Invalid factory model qualification"); }
    let Some(runtime) = runtime else { return fail(StatusCode::SERVICE_UNAVAILABLE, "Controller trial runner is unavailable"); };
    let Ok(_permit) = ACTIVE.try_acquire() else { return fail(StatusCode::TOO_MANY_REQUESTS, "Factory model trials are busy"); };
    let scope = StoredScope::new(scope.org_id(), scope.project_id(), owner);
    match measure(storage, &scope, &runtime, &body).await {
        Ok(Some((id, passed))) => super::native_json(StatusCode::OK, json!({"qualificationId":id,"passed":passed}), headers),
        Ok(None) => fail(StatusCode::CONFLICT, "The current factory model and a bounded dataset with expected replies are required"),
        Err(error) => {
            tracing::warn!(%error, "Could not record factory model qualification");
            fail(StatusCode::INTERNAL_SERVER_ERROR, "Could not record factory model qualification")
        }
    }
}

async fn measure(storage: &ProjectReads, scope: &StoredScope, runtime: &ControllerTurnRuntime,
    body: &Qualification) -> sqlx::Result<Option<(uuid::Uuid, bool)>> {
    let incumbent: Option<(String, String)> = sqlx::query_as("SELECT provider, model FROM public.factory_model_incumbents
        WHERE org_id=$1 AND project_id=$2 AND role=$3 AND tier=$4")
        .bind(scope.org_id()).bind(scope.project_key()).bind(&body.role).bind(&body.tier)
        .fetch_optional(&storage.pool).await?;
    let Some((provider, model)) = incumbent else { return Ok(None); };
    if provider == body.provider && model == body.model { return Ok(None); }
    let mut tx = storage.pool.begin().await?;
    let version: Option<i32> = sqlx::query_scalar(r#"SELECT version FROM public.scarlett_datasets
        WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3 FOR SHARE"#)
        .bind(&body.dataset_id).bind(scope.org_id()).bind(scope.project_key()).fetch_optional(&mut *tx).await?;
    let Some(version) = version else { return Ok(None); };
    let cases = cases(&mut tx, scope, &body.dataset_id, version).await?;
    tx.commit().await?;
    if cases.is_empty() || cases.len() > MAX_CHECKS || cases.iter().any(|case| case.expected.as_ref().is_none_or(String::is_empty)) {
        return Ok(None);
    }
    let outcomes = compare(storage, scope, runtime, body, (&provider, &model), &cases).await;
    let passed = outcomes.iter().all(|result| result["baselinePassed"] == true && result["replacementPassed"] == true);
    let id = sqlx::query_scalar("INSERT INTO public.factory_model_qualifications
        (org_id,project_id,role,tier,baseline_provider,baseline_model,provider,model,dataset_id,dataset_version,checks)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id")
        .bind(scope.org_id()).bind(scope.project_key()).bind(&body.role).bind(&body.tier).bind(&provider).bind(&model)
        .bind(&body.provider).bind(&body.model).bind(&body.dataset_id).bind(version).bind(json!(outcomes))
        .fetch_one(&storage.pool).await?;
    Ok(Some((id, passed)))
}

async fn cases(conn: &mut sqlx::PgConnection, scope: &StoredScope, dataset: &str, version: i32) -> sqlx::Result<Vec<Check>> {
    sqlx::query_as(r##"SELECT id,
        CASE WHEN pg_column_size(input)<=$5 THEN input ELSE 'null'::jsonb END AS input,
        CASE WHEN jsonb_typeof("groundTruth")='string' AND pg_column_size("groundTruth")<=$5
           AND pg_column_size(COALESCE("requestContext",'{}'::jsonb))<=$5 THEN "groundTruth"#>>'{}' END AS expected,
        CASE WHEN pg_column_size("requestContext")<=$5 THEN "requestContext" END AS request_context
        FROM (SELECT DISTINCT ON (i.id) i.* FROM public.scarlett_dataset_items i
           WHERE i."datasetId"=$1 AND i."organizationId"=$2 AND i."projectId"=$3 AND i."datasetVersion"<=$4
           ORDER BY i.id, i."datasetVersion" DESC) versions WHERE NOT "isDeleted" AND ("validTo" IS NULL OR "validTo">$4)
        ORDER BY id LIMIT $6"##)
        .bind(dataset).bind(scope.org_id()).bind(scope.project_key()).bind(version)
        .bind(MAX_CHECK_BYTES as i32).bind((MAX_CHECKS+1) as i64).fetch_all(conn).await
}

async fn compare(storage: &ProjectReads, scope: &StoredScope, runtime: &ControllerTurnRuntime, body: &Qualification,
    baseline: (&str, &str), cases: &[Check]) -> Vec<Value> {
    let mut outcomes = Vec::with_capacity(cases.len());
    for case in cases {
        let baseline_passed = managed::factory_check(runtime, storage, scope, baseline, &case.input,
            case.request_context.as_ref(), case.expected.as_deref()).await;
        let replacement_passed = managed::factory_check(runtime, storage, scope, (&body.provider, &body.model), &case.input,
            case.request_context.as_ref(), case.expected.as_deref()).await;
        outcomes.push(json!({"checkId":case.id,"baselinePassed":baseline_passed,"replacementPassed":replacement_passed}));
    }
    outcomes
}
