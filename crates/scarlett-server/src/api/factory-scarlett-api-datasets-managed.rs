use std::{num::NonZeroUsize, time::Duration};

use chrono::Utc;
use scarlett_runtime::pg::dataset_items::{
    MAX_DATASET_ITEM_PAGE_SIZE, list_items_at_version_in_transaction,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, types::Json};
use tokio::{sync::watch, time::sleep};

use super::{
    analysis::{
        output_processor,
        targeted_results::{self, Execution, RunKey},
    },
    *,
};

const MAX_EXPERIMENT_ITEMS: usize = 10_000;
const CLAIM_LEASE_SECONDS: i32 = 30;
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const CLAIM_SQL: &str = r#"
WITH candidate AS (
    SELECT id FROM scarlett_dataset_run_jobs
    WHERE status='pending' OR (status='running' AND "leaseUntil" <= statement_timestamp())
    ORDER BY "createdAt", id
    FOR UPDATE SKIP LOCKED
    LIMIT 1
)
UPDATE scarlett_dataset_run_jobs AS job
SET status='running', attempt=job.attempt+1, "claimToken"=gen_random_uuid()::text,
    "leaseUntil"=statement_timestamp()+($1::integer * interval '1 second'),
    "updatedAt"=statement_timestamp()
FROM candidate WHERE job.id=candidate.id
RETURNING job.id,job."experimentId",job."datasetId",job."itemId",
          job."itemDatasetVersion",job.input,job.attempt,job."claimToken""#;

#[derive(Clone)]
pub(crate) struct ManagedDatasetRuntime;

impl ManagedDatasetRuntime {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) async fn ensure_schema(pool: &PgPool) -> sqlx::Result<()> {
        let mut connection = pool.acquire().await?;
        install(&mut connection).await
    }

    pub(crate) async fn run(self, pool: PgPool, mut shutdown: watch::Receiver<bool>) -> u64 {
        let mut settled = 0_u64;
        loop {
            if *shutdown.borrow() || shutdown.has_changed().is_err() {
                break;
            }
            match pump(&pool, &mut shutdown).await {
                Ok(true) => settled = settled.saturating_add(1),
                Ok(false) => tokio::select! {
                    _ = sleep(POLL_INTERVAL) => (),
                    changed = shutdown.changed() => if changed.is_err() { break },
                },
                Err(error) => {
                    tracing::error!(%error, "Managed dataset run worker failed");
                    tokio::select! {
                        _ = sleep(POLL_INTERVAL) => (),
                        changed = shutdown.changed() => if changed.is_err() { break },
                    }
                }
            }
        }
        settled
    }
}

async fn pump(pool: &PgPool, shutdown: &mut watch::Receiver<bool>) -> sqlx::Result<bool> {
    let Some(job) = claim(pool).await? else {
        return Ok(false);
    };
    let key = RunKey {
        dataset: &job.dataset_id,
        experiment: &job.experiment_id,
        item: &job.item_id,
    };
    let capture = match targeted_results::capture(pool, key).await? {
        Ok(capture) => capture,
        Err(_) => {
            release(pool, &job.id, &job.claim_token).await?;
            return Ok(false);
        }
    };
    if capture.revision.version != job.item_dataset_version
        || (capture.purge_metadata.is_none() && capture.revision.input != job.input)
    {
        release(pool, &job.id, &job.claim_token).await?;
        return Ok(false);
    }
    let started_at = Utc::now();
    let outcome = output_processor::execute(&job.input, &Map::new());
    let completed_at = Utc::now();
    let execution = Execution {
        started_at,
        completed_at,
        outcome: Some(outcome),
    };
    #[cfg(test)]
    if let Ok(hook) = MANAGED_BEFORE_SETTLEMENT.try_with(Clone::clone) {
        hook.claimed.notify_one();
        tokio::select! {
            () = hook.resume.notified() => (),
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    release(pool, &job.id, &job.claim_token).await?;
                    return Ok(false);
                }
            }
        }
    }
    if *shutdown.borrow() || shutdown.has_changed().is_err() {
        release(pool, &job.id, &job.claim_token).await?;
        return Ok(false);
    }
    let settled = targeted_results::settle_managed(
        pool,
        key,
        &job.claim_token,
        job.attempt - 1,
        &job.id,
        capture,
        execution,
    )
    .await?;
    #[cfg(test)]
    if let Ok(hook) = MANAGED_BEFORE_SETTLEMENT.try_with(Clone::clone) {
        hook.settled.notify_one();
    }
    Ok(settled)
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct ManagedBeforeSettlement {
    pub claimed: tokio::sync::Notify,
    pub resume: tokio::sync::Notify,
    pub settled: tokio::sync::Notify,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static MANAGED_BEFORE_SETTLEMENT: std::sync::Arc<ManagedBeforeSettlement>;
}

struct ClaimedJob {
    id: String,
    experiment_id: String,
    dataset_id: String,
    item_id: String,
    item_dataset_version: i32,
    input: Value,
    attempt: i32,
    claim_token: String,
}

async fn claim(pool: &PgPool) -> sqlx::Result<Option<ClaimedJob>> {
    let mut tx = pool.begin().await?;
    let claimed =
        sqlx::query_as::<_, (String, String, String, String, i32, Value, i32, String)>(CLAIM_SQL)
            .bind(CLAIM_LEASE_SECONDS)
            .fetch_optional(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(claimed.map(
        |(
            id,
            experiment_id,
            dataset_id,
            item_id,
            item_dataset_version,
            input,
            attempt,
            claim_token,
        )| ClaimedJob {
            id,
            experiment_id,
            dataset_id,
            item_id,
            item_dataset_version,
            input,
            attempt,
            claim_token,
        },
    ))
}

async fn release(pool: &PgPool, id: &str, token: &str) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE scarlett_dataset_run_jobs SET status='pending',"claimToken"=NULL,"leaseUntil"=NULL,"updatedAt"=statement_timestamp() WHERE id=$1 AND status='running' AND "claimToken"=$2"#)
        .bind(id).bind(token).execute(pool).await?;
    Ok(())
}

pub(super) async fn install(connection: &mut sqlx::PgConnection) -> sqlx::Result<()> {
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS scarlett_dataset_run_jobs (
        id TEXT PRIMARY KEY DEFAULT gen_random_uuid()::text,
        "experimentId" TEXT NOT NULL REFERENCES scarlett_experiments(id) ON DELETE CASCADE,
        "datasetId" TEXT NOT NULL,
        "itemId" TEXT NOT NULL,
        "itemDatasetVersion" INTEGER NOT NULL,
        input JSONB NOT NULL,
        "groundTruth" JSONB,
        metadata JSONB,
        "requestContext" JSONB,
        status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','succeeded','failed')),
        attempt INTEGER NOT NULL DEFAULT 0 CHECK (attempt >= 0),
        "claimToken" TEXT,
        "leaseUntil" TIMESTAMPTZ,
        "createdAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
        "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
        UNIQUE ("experimentId","itemId"),
        CHECK ((status='running' AND "claimToken" IS NOT NULL AND "leaseUntil" IS NOT NULL)
            OR (status<>'running' AND "claimToken" IS NULL AND "leaseUntil" IS NULL))
    )"#).execute(&mut *connection).await?;
    sqlx::query(r#"CREATE INDEX IF NOT EXISTS scarlett_dataset_run_jobs_claim_idx ON scarlett_dataset_run_jobs("createdAt",id) WHERE status IN ('pending','running')"#).execute(&mut *connection).await?;
    Ok(())
}

pub(super) async fn create_experiment(
    pool: &PgPool,
    request_value: &Value,
    dataset_id: &str,
    headers: &HeaderMap,
    requested_version: Option<i32>,
) -> Response {
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                headers,
            );
        }
    };
    let dataset = sqlx::query(r#"SELECT version,"organizationId","projectId","scorerIds" FROM scarlett_datasets WHERE id=$1 FOR UPDATE"#)
        .bind(dataset_id).fetch_optional(&mut *transaction).await;
    let Some(dataset) = (match dataset {
        Ok(dataset) => dataset,
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                headers,
            );
        }
    }) else {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        );
    };
    if request_value
        .get("start")
        .is_some_and(|value| !value.is_boolean())
    {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid managed experiment request"}),
            headers,
        );
    }
    let dataset_version: i32 = dataset.get("version");
    let version = requested_version.unwrap_or(dataset_version);
    let organization_id: Option<String> = dataset.get("organizationId");
    let project_id: Option<String> = dataset.get("projectId");
    let dataset_scorers: Option<Value> = dataset.get("scorerIds");
    let request_scorers_invalid = request_value
        .get("scorerIds")
        .is_some_and(|value| !value.is_null() && !value.is_array());
    let request_scorers_unsupported = request_value
        .get("scorerIds")
        .is_some_and(|value| value.as_array().is_some_and(|scorers| !scorers.is_empty()));
    if request_scorers_invalid
        || has_scorers(dataset_scorers.as_ref())
        || request_scorers_unsupported
        || request_value
            .get("scorerVersions")
            .is_some_and(|value| !value.is_null())
    {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"Native targeted experiment scoring is not supported"}),
            headers,
        );
    }
    if request_value
        .get("start")
        .is_some_and(|value| !value.is_boolean())
        || !matches!(
            request_value.get("start").and_then(Value::as_bool),
            None | Some(true)
        )
        || !matches!(
            request_value.get("targetType").and_then(Value::as_str),
            None | Some("workflow")
        )
        || !matches!(
            request_value.get("targetId").and_then(Value::as_str),
            None | Some(output_processor::TARGET_ID)
        )
        || request_value
            .get("scorerVersions")
            .is_some_and(|value| !value.is_null())
    {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid managed experiment request"}),
            headers,
        );
    }
    let Some(page_size) = NonZeroUsize::new(MAX_DATASET_ITEM_PAGE_SIZE) else {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating experiment"}),
            headers,
        );
    };
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = match list_items_at_version_in_transaction(
            &mut transaction,
            dataset_id,
            version,
            cursor.as_deref(),
            page_size,
        )
        .await
        {
            Ok(page) => page,
            Err(_) => {
                transaction.rollback().await.ok();
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error creating experiment"}),
                    headers,
                );
            }
        };
        if page.items.is_empty() {
            break;
        }
        if items
            .len()
            .checked_add(page.items.len())
            .is_none_or(|count| count > MAX_EXPERIMENT_ITEMS)
        {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Experiment exceeds the supported 10000 item limit"}),
                headers,
            );
        }
        if items.try_reserve(page.items.len()).is_err() {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                headers,
            );
        }
        for item in &page.items {
            let pinned = sqlx::query_scalar::<_, i32>(r#"SELECT 1 FROM scarlett_dataset_items
                WHERE id=$1 AND "datasetId"=$2 AND "datasetVersion"=$3 AND NOT "isDeleted" FOR SHARE"#)
                .bind(&item.item_id).bind(dataset_id).bind(item.dataset_version)
                .fetch_optional(&mut *transaction).await;
            if !matches!(pinned, Ok(Some(_))) {
                transaction.rollback().await.ok();
                return native_json(
                    StatusCode::CONFLICT,
                    json!({"error":"Dataset changed while creating experiment"}),
                    headers,
                );
            }
            if has_scorers(item.scorer_ids.as_ref())
                || item
                    .request_context
                    .as_ref()
                    .is_some_and(|context| !context.is_object())
                || output_processor::validate(&item.input).is_err()
            {
                transaction.rollback().await.ok();
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":format!("Item {} has unsupported input for target workflow", item.item_id)}),
                    headers,
                );
            }
        }
        cursor = page.next_cursor;
        let has_more = cursor.is_some();
        items.extend(page.items);
        if !has_more {
            break;
        }
    }
    if items.is_empty() {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Cannot run experiment: dataset \"{dataset_id}\" has no items at version {version}")}),
            headers,
        );
    }
    let Ok(total_items) = i32::try_from(items.len()) else {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Experiment item count exceeds the supported range"}),
            headers,
        );
    };
    let started_at = Utc::now();
    let inserted = sqlx::query_scalar::<_, String>(r#"INSERT INTO scarlett_experiments(id,name,description,metadata,provenance,"experimentSetId","comparisonId","variantId","trialIndex","datasetId","datasetVersion","targetType","targetId","scorerIds",status,"totalItems","succeededCount","failedCount","skippedCount","startedAt","startedAtZ","organizationId","projectId","createdAt","createdAtZ","updatedAt","updatedAtZ") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'workflow','code-agent-output-processor',NULL,'running',$12,0,0,0,$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$13,$14,$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC') RETURNING id"#)
        .bind(request_value.get("id").and_then(Value::as_str))
        .bind(request_value.get("name").and_then(Value::as_str))
        .bind(request_value.get("description").and_then(Value::as_str))
        .bind(request_value.get("metadata").filter(|value| !value.is_null()).map(Json))
        .bind(request_value.get("provenance").filter(|value| !value.is_null()).map(Json))
        .bind(request_value.pointer("/grouping/experimentSetId").and_then(Value::as_str))
        .bind(request_value.pointer("/grouping/comparisonId").and_then(Value::as_str))
        .bind(request_value.pointer("/grouping/variantId").and_then(Value::as_str))
        .bind(request_value.pointer("/grouping/trialIndex").and_then(Value::as_i64).and_then(|value| i32::try_from(value).ok()))
        .bind(dataset_id).bind(version).bind(total_items).bind(organization_id).bind(project_id).bind(started_at)
        .fetch_one(&mut *transaction).await;
    if inserted.is_err() {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating experiment"}),
            headers,
        );
    }
    let experiment_id = match inserted {
        Ok(experiment_id) => experiment_id,
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                headers,
            );
        }
    };
    for batch in items.chunks(1_000) {
        let mut builder = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO scarlett_dataset_run_jobs("experimentId","datasetId","itemId","itemDatasetVersion",input,"groundTruth",metadata,"requestContext") "#,
        );
        builder.push_values(batch.iter(), |mut row, item| {
            row.push_bind(&experiment_id)
                .push_bind(dataset_id)
                .push_bind(&item.item_id)
                .push_bind(item.dataset_version)
                .push_bind(Json(&item.input))
                .push_bind(item.ground_truth.as_ref().map(Json))
                .push_bind(item.metadata.as_ref().map(Json))
                .push_bind(item.request_context.as_ref().map(Json));
        });
        if builder.build().execute(&mut *transaction).await.is_err() {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                headers,
            );
        }
    }
    if transaction.commit().await.is_err() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating experiment"}),
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"experimentId":experiment_id,"status":"running","totalItems":items.len(),"datasetVersion":version,"succeededCount":0,"failedCount":0,"startedAt":started_at.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),"completedAt":null,"results":[]}),
        headers,
    )
}

fn has_scorers(value: Option<&Value>) -> bool {
    value
        .is_some_and(|scorers| !scorers.is_null() && !scorers.as_array().is_some_and(Vec::is_empty))
}
