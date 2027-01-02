use std::{num::NonZeroUsize, time::Duration};

use chrono::Utc;
use futures_util::stream::{FuturesUnordered, StreamExt};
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

#[path = "datasets-managed-agent.rs"]
mod agent;
#[path = "datasets-managed-target.rs"]
mod target;
#[path = "datasets-controller-trial.rs"]
pub(super) mod controller_trial;

pub(in crate::units) use controller_trial::factory_check;
use target::{ScoringPlan, TargetRun};
pub(super) use agent::AgentRun;
pub(super) use target::execute_input_workflow;

const MAX_EXPERIMENT_ITEMS: usize = 10_000;
const MAX_ACTIVE_ITEMS: usize = 4;
const CLAIM_LEASE_SECONDS: i32 = 30;
const LEASE_RENEWAL: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const CLAIM_SQL: &str = r#"
WITH candidate AS (
    SELECT id FROM scarlett_dataset_run_jobs AS queued
    WHERE (status='pending' OR (status='running' AND "leaseUntil" <= statement_timestamp()))
      AND ("agentRun"->>'maxConcurrency' IS NULL OR ("agentRun"->>'maxConcurrency')::bigint > (
          SELECT count(*) FROM scarlett_dataset_run_jobs AS active
          WHERE active."experimentId"=queued."experimentId" AND active.status='running'
            AND active."leaseUntil" > statement_timestamp()
      ))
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
          job."itemDatasetVersion",job.input,job.attempt,job."claimToken",job."agentRun",job."scorePlan",job."requestContext""#;

pub(crate) struct ManagedDatasetRuntime {
    project: ProjectReads,
    judge: crate::units::stored_judge_runtime::StoredJudgeConfig,
    controller: Option<std::sync::Arc<crate::units::agent_controller::ControllerTurnRuntime>>,
}

impl ManagedDatasetRuntime {
    pub(crate) fn new(project: ProjectReads) -> Self {
        Self { project, judge: Default::default(), controller: None }
    }

    pub(crate) fn with_controller(mut self, dispatch: &crate::units::DispatchRuntime) -> Self {
        self.controller = Some(dispatch.turns.clone());
        self
    }

    pub(crate) fn with_stored_judge(mut self, judge: crate::units::stored_judge_runtime::StoredJudgeConfig) -> Self {
        self.judge = judge;
        self
    }

    pub(crate) async fn run(self, mut shutdown: watch::Receiver<bool>) -> u64 {
        let mut settled = 0_u64;
        let mut active = FuturesUnordered::new();
        while !stopping(&shutdown) {
            if active.len() < MAX_ACTIVE_ITEMS {
                match claim(&self.project.pool).await {
                    Ok(Some(job)) => {
                        active.push(self.run_job(job, shutdown.clone()));
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) => tracing::error!(%error, "Could not claim a managed dataset item"),
                }
            }
            tokio::select! {
                Some(done) = active.next() => settled = settled.saturating_add(u64::from(done)),
                () = sleep(POLL_INTERVAL) => (),
                changed = shutdown.changed() => if changed.is_err() { break },
            }
        }
        // Each job sees the same stop signal and hands its claim back.
        while let Some(done) = active.next().await {
            settled = settled.saturating_add(u64::from(done));
        }
        settled
    }

    async fn run_job(&self, mut job: ClaimedJob, mut shutdown: watch::Receiver<bool>) -> bool {
        let settled = settle_job(&self.project, &mut job, &mut shutdown, &self.judge, self.controller.as_deref())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "Managed dataset item failed");
                false
            });
        if !settled {
            sleep(POLL_INTERVAL).await;
        }
        settled
    }
}

fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

/// Returns once the claim belongs to someone else.
async fn hold_lease(pool: &PgPool, job: &ClaimedJob) {
    loop {
        sleep(LEASE_RENEWAL).await;
        let renewed = sqlx::query(
            r#"UPDATE scarlett_dataset_run_jobs
               SET "leaseUntil"=statement_timestamp()+($3::integer * interval '1 second')
               WHERE id=$1 AND "claimToken"=$2 AND status='running' AND "leaseUntil">statement_timestamp()"#,
        )
        .bind(&job.id)
        .bind(&job.claim_token)
        .bind(CLAIM_LEASE_SECONDS)
        .execute(pool)
        .await;
        match renewed {
            Ok(result) if result.rows_affected() == 0 => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "Could not renew a managed dataset item lease");
                return;
            }
        }
    }
}

async fn settle_job(
    project: &ProjectReads,
    job: &mut ClaimedJob,
    shutdown: &mut watch::Receiver<bool>,
    judge: &crate::units::stored_judge_runtime::StoredJudgeConfig,
    controller: Option<&crate::units::agent_controller::ControllerTurnRuntime>,
) -> sqlx::Result<bool> {
    let pool = &project.pool;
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
    let target_id = capture.binding.target_id.as_deref().unwrap_or_default();
    let kind = capture.binding.target_type.as_deref().unwrap_or_default();
    let (outcome, retries) = match TargetRun::resolve(kind, target_id, job.agent.as_ref()) {
        None => (Err(output_processor::ProcessorError::Input("Saved target is unavailable")), 0),
        Some(target) => tokio::select! {
            biased;
            () = async { while !stopping(shutdown) { let _ = shutdown.changed().await; } } => {
                release(pool, &job.id, &job.claim_token).await?;
                return Ok(false);
            }
            () = hold_lease(pool, job) => return Ok(false),
            run = target.execute(project, job, &capture, judge, controller) => run,
        },
    };
    let completed_at = Utc::now();
    let execution = Execution {
        started_at,
        completed_at,
        outcome: Some(outcome),
        retries,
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
    let auth;
    let project_id;
    let admission = job.score_plan.take().map(ScoringPlan::into_parts);
    let admission = if let Some((identity, project, judges)) = admission {
        auth = identity;
        project_id = project;
        Some(targeted_scoring::Admission {
            auth: &auth,
            project_id: &project_id,
            judges,
            target_id,
        })
    } else {
        None
    };
    let settled = targeted_results::settle_managed(
        pool,
        key,
        &job.claim_token,
        job.attempt - 1,
        &job.id,
        &capture,
        execution,
        admission,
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
    agent: Option<AgentRun>,
    score_plan: Option<ScoringPlan>,
    request_context: Option<Json<Value>>,
}

impl ClaimedJob {
    fn request_context_map(&self) -> Map<String, Value> {
        self.request_context
            .as_ref()
            .and_then(|Json(value)| value.as_object().cloned())
            .unwrap_or_default()
    }
}

async fn claim(pool: &PgPool) -> sqlx::Result<Option<ClaimedJob>> {
    let mut tx = pool.begin().await?;
    let claimed = sqlx::query(CLAIM_SQL)
        .bind(CLAIM_LEASE_SECONDS)
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    claimed
        .map(|row| {
            Ok(ClaimedJob {
                id: row.try_get("id")?,
                experiment_id: row.try_get("experimentId")?,
                dataset_id: row.try_get("datasetId")?,
                item_id: row.try_get("itemId")?,
                item_dataset_version: row.try_get("itemDatasetVersion")?,
                input: row.try_get("input")?,
                attempt: row.try_get("attempt")?,
                claim_token: row.try_get("claimToken")?,
                score_plan: row.try_get::<Option<Json<ScoringPlan>>, _>("scorePlan")?.map(|v| v.0),
                agent: row
                    .try_get::<Option<Json<AgentRun>>, _>("agentRun")?
                    .map(|Json(agent)| agent),
                request_context: row.try_get::<Option<Json<Value>>, _>("requestContext")?,
            })
        })
        .transpose()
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
    sqlx::query(
        r#"ALTER TABLE scarlett_dataset_run_jobs ADD COLUMN IF NOT EXISTS "agentRun" JSONB, ADD COLUMN IF NOT EXISTS "scorePlan" JSONB"#,
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query(r#"DO $$ BEGIN
        IF EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid='scarlett_dataset_run_jobs'::regclass
            AND conname='scarlett_dataset_run_jobs_status_check'
            AND pg_get_constraintdef(oid) NOT LIKE '%cancelled%') THEN
            ALTER TABLE scarlett_dataset_run_jobs DROP CONSTRAINT scarlett_dataset_run_jobs_status_check,
                ADD CONSTRAINT scarlett_dataset_run_jobs_status_check
                CHECK (status IN ('pending','running','succeeded','failed','cancelled'));
        END IF;
    END $$"#).execute(&mut *connection).await?;
    sqlx::query(r#"CREATE INDEX IF NOT EXISTS scarlett_dataset_run_jobs_claim_idx ON scarlett_dataset_run_jobs("createdAt",id) WHERE status IN ('pending','running')"#).execute(&mut *connection).await?;
    Ok(())
}

pub(super) async fn create_experiment(
    pool: &PgPool,
    request_value: &Value,
    dataset_id: &str,
    scope: &StoredScope,
    headers: &HeaderMap,
    requested_version: Option<i32>,
    explicit_pins: Map<String, Value>,
    agent: Option<AgentRun>,
    scoring_runtime: Option<&targeted_scoring::ScoringRuntime>,
    wait_for_completion: bool,
) -> Response {
    let target_type = request_value["targetType"].as_str().unwrap_or_default();
    let target_id = request_value["targetId"].as_str().unwrap_or_default();
    if target_type == "scorer" && !crate::units::stored_judge_runtime::builtin::local(target_id)
        && !scoring_runtime.is_some_and(targeted_scoring::ScoringRuntime::enabled)
    {
        return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Scorer runtime unavailable"}), headers);
    }
    let Some(target) = TargetRun::resolve(target_type, target_id, agent.as_ref()) else {
        return native_json(StatusCode::NOT_FOUND, json!({"error":"Target not found"}), headers);
    };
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
    let dataset = sqlx::query(r#"SELECT version,"organizationId","projectId","scorerIds" FROM scarlett_datasets WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3 FOR UPDATE"#)
        .bind(dataset_id).bind(&scope.org_id()).bind(&scope.project_key()).fetch_optional(&mut *transaction).await;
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
    let dataset_scorers: Option<Value> = dataset.get("scorerIds");
    let draft = sqlx::query_as::<_, (Option<Value>, Option<Value>, Option<Value>)>(
        r#"SELECT "scorerIds","scorerVersions","requestContext" FROM scarlett_experiments
           WHERE id=$1 AND "datasetId"=$2 AND "organizationId"=$3 AND "projectId"=$4
             AND status='pending' FOR UPDATE"#,
    ).bind(request_value["id"].as_str()).bind(dataset_id).bind(scope.org_id())
        .bind(scope.project_key()).fetch_optional(&mut *transaction).await;
    let (saved_scorers, saved_pins, saved_context) = match draft {
        Ok(Some(fields)) => fields,
        Ok(None) => (None, None, None),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error reading experiment settings"}), headers),
    };
    let experiment_scorers = saved_scorers.as_ref().or_else(|| request_value.get("scorerIds").filter(|ids| !ids.is_null()));
    let mut plans = Vec::new();
    let mut pins = saved_pins.unwrap_or_else(|| json!({}));
    for (id, version) in explicit_pins {
        if pins.get(&id).is_some_and(|saved| saved != &version) {
            return native_json(StatusCode::CONFLICT,
                json!({"error":"The draft already pins a different scorer version"}), headers);
        }
        pins[id.as_str()] = version;
    }
    if request_value
        .get("start")
        .is_some_and(|value| !value.is_boolean())
        || !matches!(
            request_value.get("start").and_then(Value::as_bool),
            None | Some(true)
        )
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
        if wait_for_completion && items.len().saturating_add(page.items.len()) > 512 {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Awaited experiment exceeds the 512 result limit"}),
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
            let references = experiment_scorers
                .or(item.scorer_ids.as_ref().filter(|ids| !ids.is_null()))
                .or(dataset_scorers.as_ref());
            let plan = if let Some(ids) = references.filter(|ids| has_scorers(Some(ids))) {
                if !scoring_runtime.is_some_and(|runtime| runtime.enabled()
                    || crate::units::stored_judge_runtime::builtin::local_only(ids)) {
                    return native_json(StatusCode::NOT_IMPLEMENTED,
                        json!({"error":"Native targeted experiment scoring is not supported"}), headers);
                }
                let plan = match ScoringPlan::resolve(&mut transaction, scope, ids, Some(&pins), headers).await {
                    Ok(plan) => plan,
                    Err(response) => return response,
                };
                plan.extend_pins(&mut pins);
                Some(plan)
            } else {
                None
            };
            plans.push(plan);
            let input = target.validate(&item.input);
            if item
                    .request_context
                    .as_ref()
                    .is_some_and(|context| !context.is_object())
                || input.is_err()
            {
                transaction.rollback().await.ok();
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":format!("Item {} has unsupported input for target {target_type}", item.item_id)}),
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
    let experiment_context = saved_context.as_ref().or_else(|| request_value
        .get("requestContext").filter(|value| value.is_object()));
    let started_at = Utc::now();
    let inserted = sqlx::query_scalar::<_, String>(r#"INSERT INTO scarlett_experiments(id,name,description,metadata,provenance,"experimentSetId","comparisonId","variantId","trialIndex","datasetId","datasetVersion","targetType","targetId","scorerIds","scorerVersions",status,"totalItems","succeededCount","failedCount","skippedCount","startedAt","startedAtZ","organizationId","projectId","createdAt","createdAtZ","updatedAt","updatedAtZ","requestContext") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$16,$17,$19,$20,'running',$12,0,0,0,$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$13,$14,$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$15::timestamptz AT TIME ZONE 'UTC',$18::jsonb)
        ON CONFLICT (id) DO UPDATE SET status='running',"startedAt"=EXCLUDED."startedAt",
            "startedAtZ"=EXCLUDED."startedAtZ","updatedAt"=EXCLUDED."updatedAt",
            "updatedAtZ"=EXCLUDED."updatedAtZ","totalItems"=EXCLUDED."totalItems",
            "scorerIds"=EXCLUDED."scorerIds","scorerVersions"=EXCLUDED."scorerVersions",
            "requestContext"=EXCLUDED."requestContext"
        WHERE scarlett_experiments.status='pending'
          AND scarlett_experiments."datasetId"=EXCLUDED."datasetId"
          AND scarlett_experiments."datasetVersion"=EXCLUDED."datasetVersion"
          AND scarlett_experiments."organizationId"=EXCLUDED."organizationId"
          AND scarlett_experiments."projectId"=EXCLUDED."projectId"
          AND scarlett_experiments."targetType"=EXCLUDED."targetType"
          AND scarlett_experiments."targetId"=EXCLUDED."targetId"
          AND NOT EXISTS (SELECT 1 FROM scarlett_experiment_results r WHERE r."experimentId"=$1)
        RETURNING id"#)
        .bind(request_value.get("id").and_then(Value::as_str))
        .bind(request_value.get("name").and_then(Value::as_str))
        .bind(request_value.get("description").and_then(Value::as_str))
        .bind(request_value.get("metadata").filter(|value| !value.is_null()).map(Json))
        .bind(request_value.get("provenance").filter(|value| !value.is_null()).map(Json))
        .bind(request_value.pointer("/grouping/experimentSetId").and_then(Value::as_str))
        .bind(request_value.pointer("/grouping/comparisonId").and_then(Value::as_str))
        .bind(request_value.pointer("/grouping/variantId").and_then(Value::as_str))
        .bind(request_value.pointer("/grouping/trialIndex").and_then(Value::as_i64).and_then(|value| i32::try_from(value).ok()))
        .bind(dataset_id).bind(version).bind(total_items).bind(&scope.org_id()).bind(&scope.project_key()).bind(started_at)
        .bind(target_type).bind(target_id)
        .bind(experiment_context.map(Json))
        .bind(experiment_scorers.map(Json))
        .bind(pins.as_object().filter(|pins| !pins.is_empty()).map(Json))
        .fetch_one(&mut *transaction).await;
    if matches!(&inserted, Err(sqlx::Error::RowNotFound)) {
        return native_json(StatusCode::CONFLICT,
            json!({"error":"Experiment changed or already has results"}), headers);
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
    for (batch, plans) in items.chunks(1_000).zip(plans.chunks(1_000)) {
        let mut builder = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO scarlett_dataset_run_jobs("experimentId","datasetId","itemId","itemDatasetVersion",input,"groundTruth",metadata,"requestContext","agentRun","scorePlan") "#,
        );
        builder.push_values(batch.iter().zip(plans), |mut row, (item, plan)| {
            row.push_bind(&experiment_id)
                .push_bind(dataset_id)
                .push_bind(&item.item_id)
                .push_bind(item.dataset_version)
                .push_bind(Json(&item.input))
                .push_bind(item.ground_truth.as_ref().map(Json))
                .push_bind(item.metadata.as_ref().map(Json))
                .push_bind(merged_request_context(experiment_context, item.request_context.as_ref()))
                .push_bind(agent.as_ref().map(Json))
                .push_bind(plan.as_ref().map(Json));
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
    if wait_for_completion {
        drop(items);
        drop(plans);
        return super::experiments::completion::await_completion(
            pool, scope, headers, dataset_id, &experiment_id,
        )
        .await;
    }
    native_json(
        StatusCode::OK,
        json!({"experimentId":experiment_id,"status":"running","totalItems":items.len(),"datasetVersion":version,"succeededCount":0,"failedCount":0,"startedAt":started_at.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),"completedAt":null,"results":[]}),
        headers,
    )
}

/// Experiment-level context is the default; item-level keys override it.
pub(super) fn merged_request_context(
    experiment: Option<&Value>,
    item: Option<&Value>,
) -> Option<Json<Value>> {
    let item = item.filter(|value| value.is_object());
    let experiment = experiment.filter(|value| value.is_object());
    match (experiment, item) {
        (None, None) => None,
        (Some(_), None) => experiment.map(|value| Json(value.clone())),
        (None, Some(_)) => item.map(|value| Json(value.clone())),
        (Some(experiment), Some(item)) => {
            let mut merged = experiment
                .as_object()
                .map_or_else(serde_json::Map::new, Clone::clone);
            if let Some(entries) = item.as_object() {
                merged.extend(entries.clone());
            }
            Some(Json(Value::Object(merged)))
        }
    }
}

pub(super) async fn cancel(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    dataset: &str,
    experiment: &str,
) -> Response {
    let result = async {
        let mut tx = pool.begin().await?;
        if !lock_dataset_scoped(&mut tx, dataset, scope).await? {
            return Ok::<_, sqlx::Error>(None);
        }
        let status = sqlx::query_scalar::<_, String>(r#"SELECT status FROM scarlett_experiments
            WHERE id=$1 AND "datasetId"=$2 AND "organizationId"=$3 AND "projectId"=$4 FOR UPDATE"#)
            .bind(experiment).bind(dataset).bind(scope.org_id()).bind(scope.project_key())
            .fetch_optional(&mut *tx).await?;
        let Some(status) = status else { return Ok(None) };
        if status != "running" {
            return Ok(Some(status == "cancelled"));
        }
        let skipped = sqlx::query(r#"UPDATE scarlett_dataset_run_jobs SET status='cancelled',
            "claimToken"=NULL,"leaseUntil"=NULL,"updatedAt"=now()
            WHERE "experimentId"=$1 AND "datasetId"=$2 AND status IN ('pending','running')"#)
            .bind(experiment).bind(dataset).execute(&mut *tx).await?.rows_affected();
        if skipped == 0 { return Ok(Some(false)) }
        sqlx::query(r#"UPDATE scarlett_experiments SET status='cancelled',
            "skippedCount"="totalItems"-"succeededCount"-"failedCount",
            "completedAt"=now() AT TIME ZONE 'UTC',"completedAtZ"=now(),
            "updatedAt"=now() AT TIME ZONE 'UTC',"updatedAtZ"=now() WHERE id=$1"#)
            .bind(experiment).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Some(true))
    }.await;
    match result {
        Ok(Some(true)) => get_dataset_experiment(pool, scope, headers, dataset, experiment).await,
        Ok(Some(false)) => native_json(StatusCode::CONFLICT,
            json!({"error":"Experiment is not an active managed run"}), headers),
        Ok(None) => native_json(StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error cancelling experiment"}), headers),
    }
}

fn has_scorers(value: Option<&Value>) -> bool {
    value
        .is_some_and(|scorers| !scorers.is_null() && !scorers.as_array().is_some_and(Vec::is_empty))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claimed_job_request_context_map_returns_object_context() {
        let job = ClaimedJob {
            id: "job-1".to_owned(),
            experiment_id: "exp-1".to_owned(),
            dataset_id: "ds-1".to_owned(),
            item_id: "item-1".to_owned(),
            item_dataset_version: 1,
            input: json!({"phase":"outputStep"}),
            attempt: 1,
            claim_token: "token".to_owned(),
            agent: None,
            score_plan: None,
            request_context: Some(Json(json!({"region":"eu","flag":true}))),
        };
        let context = job.request_context_map();
        assert_eq!(context.get("region").and_then(Value::as_str), Some("eu"));
        assert_eq!(context.get("flag").and_then(Value::as_bool), Some(true));
    }

    #[test]
    fn claimed_job_request_context_map_defaults_empty_without_context() {
        let job = ClaimedJob {
            id: "job-1".to_owned(),
            experiment_id: "exp-1".to_owned(),
            dataset_id: "ds-1".to_owned(),
            item_id: "item-1".to_owned(),
            item_dataset_version: 1,
            input: json!({"phase":"outputStep"}),
            attempt: 1,
            claim_token: "token".to_owned(),
            agent: None,
            score_plan: None,
            request_context: None,
        };
        assert!(job.request_context_map().is_empty());
    }
}
