use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{Postgres, Transaction, types::Json};

use super::super::lock_dataset;
use super::{PgPool, Value, output_processor::ProcessorError};

#[derive(Clone, Copy)]
pub(crate) struct RunKey<'a> {
    pub dataset: &'a str,
    pub experiment: &'a str,
    pub item: &'a str,
}

#[derive(PartialEq, sqlx::FromRow)]
pub(crate) struct Binding {
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub pin: Option<i32>,
    organization_id: Option<String>,
    project_id: Option<String>,
    dataset_organization_id: Option<String>,
    dataset_project_id: Option<String>,
    pub scorer_ids: Option<Value>,
    agent_version: Option<String>,
    scorer_versions: Option<Value>,
    created_at: NaiveDateTime,
    dataset_created_at: NaiveDateTime,
}

#[derive(sqlx::FromRow)]
struct Parent {
    #[sqlx(flatten)]
    binding: Binding,
    status: String,
    dataset_scorer_ids: Option<Value>,
}

#[derive(PartialEq, sqlx::FromRow)]
pub(crate) struct Revision {
    version: i32,
    pub input: Value,
    ground_truth: Option<Value>,
    metadata: Option<Value>,
    pub context: Option<Value>,
    pub scorer_ids: Option<Value>,
}

pub(crate) struct Capture {
    pub binding: Binding,
    pub revision: Revision,
    pub dataset_scorer_ids: Option<Value>,
    pub purge_metadata: Option<Value>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Rejected {
    DatasetMissing,
    ExperimentMissing,
    Targetless,
    Terminal(&'static str),
    ItemMissing(Option<i32>),
    Changed,
}

type Inspection<T> = sqlx::Result<Result<T, Rejected>>;

async fn inspect(tx: &mut Transaction<'_, Postgres>, key: RunKey<'_>) -> Inspection<Capture> {
    if !lock_dataset(tx, key.dataset).await? {
        return Ok(Err(Rejected::DatasetMissing));
    }
    let Some(parent) = lock_experiment(tx, key).await? else {
        return Ok(Err(Rejected::ExperimentMissing));
    };
    let binding = parent.binding;
    if binding.target_type.is_none() || binding.target_id.is_none() {
        return Ok(Err(Rejected::Targetless));
    }
    match parent.status.as_str() {
        "completed" => return Ok(Err(Rejected::Terminal("completed"))),
        "failed" => return Ok(Err(Rejected::Terminal("failed"))),
        _ => {}
    }
    let Some(revision) = load_revision(tx, key, binding.pin).await? else {
        return Ok(Err(Rejected::ItemMissing(binding.pin)));
    };
    let purge_metadata = sqlx::query_scalar(
        r#"SELECT metadata FROM mastra_dataset_items
           WHERE id=$1 AND "datasetId"=$2 AND metadata->>'__purged'='true'
           ORDER BY "datasetVersion" DESC LIMIT 1"#,
    )
    .bind(key.item)
    .bind(key.dataset)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(Ok(Capture {
        binding,
        revision,
        dataset_scorer_ids: parent.dataset_scorer_ids,
        purge_metadata,
    }))
}

async fn lock_experiment(
    tx: &mut Transaction<'_, Postgres>,
    key: RunKey<'_>,
) -> sqlx::Result<Option<Parent>> {
    sqlx::query_as(
        r#"SELECT e."targetType" AS target_type,e."targetId" AS target_id,e.status,
                  e."datasetVersion" AS pin,e."createdAt" AS created_at,e."agentVersion" AS agent_version,
                  e."scorerIds" AS scorer_ids,e."scorerVersions" AS scorer_versions,
                  e."organizationId" AS organization_id,e."projectId" AS project_id,
                  d."organizationId" AS dataset_organization_id,d."projectId" AS dataset_project_id,
                  d."scorerIds" AS dataset_scorer_ids,
                  d."createdAt"::timestamp AS dataset_created_at
           FROM mastra_experiments e JOIN mastra_datasets d ON d.id=e."datasetId"
           WHERE e.id=$1 AND e."datasetId"=$2 FOR UPDATE OF e"#,
    )
    .bind(key.experiment)
    .bind(key.dataset)
    .fetch_optional(&mut **tx)
    .await
}

async fn load_revision(
    tx: &mut Transaction<'_, Postgres>,
    key: RunKey<'_>,
    pin: Option<i32>,
) -> sqlx::Result<Option<Revision>> {
    sqlx::query_as(
        r#"SELECT "datasetVersion" AS version,input,"groundTruth" AS ground_truth,metadata,
                  "requestContext" AS context,"scorerIds" AS scorer_ids
           FROM mastra_dataset_items WHERE id=$1 AND "datasetId"=$2 AND NOT "isDeleted"
             AND (($3::integer IS NULL AND "validTo" IS NULL)
                  OR ("datasetVersion"<=$3 AND ("validTo" IS NULL OR "validTo">$3)))
           ORDER BY "datasetVersion" DESC LIMIT 1 FOR SHARE"#,
    )
    .bind(key.item)
    .bind(key.dataset)
    .bind(pin)
    .fetch_optional(&mut **tx)
    .await
}

pub(crate) async fn capture(pool: &PgPool, key: RunKey<'_>) -> Inspection<Capture> {
    let mut tx = pool.begin().await?;
    let captured = inspect(&mut tx, key).await?;
    tx.commit().await?;
    Ok(captured)
}

pub(crate) struct Execution {
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub outcome: Option<Result<Value, ProcessorError>>,
}

pub(crate) async fn settle(
    pool: &PgPool,
    key: RunKey<'_>,
    attempt: i32,
    captured: Capture,
    execution: Execution,
) -> Inspection<Value> {
    let mut tx = pool.begin().await?;
    let current = match inspect(&mut tx, key).await? {
        Ok(current) => current,
        Err(rejection) => {
            tx.rollback().await?;
            return Ok(Err(rejection));
        }
    };
    let binding_changed = current.binding != captured.binding
        || current.revision.version != captured.revision.version;
    let unpurged_data_changed = current.purge_metadata.is_none()
        && (current.revision != captured.revision
            || current.dataset_scorer_ids != captured.dataset_scorer_ids
            || captured.purge_metadata.is_some());
    if binding_changed || unpurged_data_changed {
        tx.rollback().await?;
        return Ok(Err(Rejected::Changed));
    }
    drop(captured);
    let scorer_job = scorer_job_spec(&current)?;
    let result = write_result(&mut tx, key, attempt, current, execution).await?;
    enqueue_scorer_job(&mut tx, key, attempt, &result, scorer_job).await?;
    tx.commit().await?;
    Ok(Ok(result))
}

pub(in super::super) fn experiment_result_projection(target: &str) -> String {
    let started = utc_result_date("startedAt");
    let completed = utc_result_date("completedAt");
    let created = utc_result_date("createdAt");
    format!(
        r#"(to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt')
        || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',{target})
        || CASE WHEN {target} IS NOT NULL THEN jsonb_build_object(
            'startedAt',{started},'completedAt',{completed},'createdAt',{created}
        ) ELSE '{{}}'::jsonb END"#,
    )
}

fn utc_result_date(column: &str) -> String {
    format!(
        r#"to_char(COALESCE(CASE WHEN pg_typeof(r."{column}Z")='timestamptz'::regtype
            THEN r."{column}Z"::timestamptz AT TIME ZONE 'UTC'
            ELSE r."{column}Z"::timestamp END,r."{column}"),'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')"#
    )
}

fn scorer_job_spec(capture: &Capture) -> sqlx::Result<Option<(Value, Option<Value>)>> {
    if capture.purge_metadata.is_some() {
        return Ok(None);
    }
    let scorer_ids = [
        capture.binding.scorer_ids.as_ref(),
        capture.revision.scorer_ids.as_ref(),
        capture.dataset_scorer_ids.as_ref(),
    ]
    .into_iter()
    .flatten()
    .find(|ids| !ids.is_null());
    let Some(scorer_ids) = scorer_ids else {
        return Ok(None);
    };
    let Some(items) = scorer_ids.as_array() else {
        return Err(sqlx::Error::Protocol(
            "Targeted experiment scorerIds are not an array".to_owned(),
        ));
    };
    if items.iter().any(|item| !item.is_string()) {
        return Err(sqlx::Error::Protocol(
            "Targeted experiment scorerIds contain a non-string value".to_owned(),
        ));
    }
    if items.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        scorer_ids.clone(),
        capture.binding.scorer_versions.clone(),
    )))
}

async fn enqueue_scorer_job(
    tx: &mut Transaction<'_, Postgres>,
    key: RunKey<'_>,
    attempt: i32,
    result: &Value,
    scorer_job: Option<(Value, Option<Value>)>,
) -> sqlx::Result<()> {
    let Some((scorer_ids, scorer_versions)) = scorer_job else {
        return Ok(());
    };
    let Some(result_id) = result.get("id").and_then(Value::as_str) else {
        return Err(sqlx::Error::Protocol(
            "Targeted result has no id for scorer admission".to_owned(),
        ));
    };
    sqlx::query(
        r#"INSERT INTO mastra_experiment_scorer_jobs
           (id,"experimentId","itemId",attempt,"resultId","scorerIds","scorerVersions",status,"createdAt","updatedAt")
           VALUES(gen_random_uuid()::text,$1,$2,$3,$4,$5,$6,'pending',now(),now())
           ON CONFLICT ("experimentId","itemId",attempt) DO NOTHING"#,
    )
    .bind(key.experiment)
    .bind(key.item)
    .bind(attempt)
    .bind(result_id)
    .bind(Json(scorer_ids))
    .bind(scorer_versions.map(Json))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn write_result(
    tx: &mut Transaction<'_, Postgres>,
    key: RunKey<'_>,
    attempt: i32,
    current: Capture,
    execution: Execution,
) -> sqlx::Result<Value> {
    sqlx::query("SET LOCAL TIME ZONE 'UTC'").execute(&mut **tx).await?;
    let projection = experiment_result_projection("'workflow'::text");
    let query = format!(
        r#"WITH existing AS (
            SELECT id FROM mastra_experiment_results
            WHERE "experimentId"=$1 AND "itemId"=$2 AND COALESCE(attempt,0)=$3
            ORDER BY attempt NULLS LAST,"createdAt",id LIMIT 1 FOR UPDATE
        ), updated AS (
            UPDATE mastra_experiment_results
            SET "itemDatasetVersion"=$4,input=$5,output=$6,"groundTruth"=$7,metadata=$8,error=$9,
                "organizationId"=$10,"projectId"=$11,
                "startedAt"=$12::timestamptz AT TIME ZONE 'UTC',"startedAtZ"=$12,
                "completedAt"=$13::timestamptz AT TIME ZONE 'UTC',"completedAtZ"=$13,
                "retryCount"=0,attempt=$3,"traceId"=NULL,status=NULL,tags=NULL,"toolMockReport"=NULL,
                comment=CASE WHEN $14 THEN NULL ELSE comment END
            WHERE id=(SELECT id FROM existing) RETURNING *
        ), inserted AS (
            INSERT INTO mastra_experiment_results (
                id,"experimentId","itemId",attempt,"itemDatasetVersion",input,output,"groundTruth",metadata,error,
                "organizationId","projectId","startedAt","startedAtZ","completedAt","completedAtZ","retryCount","createdAt","createdAtZ"
            ) SELECT gen_random_uuid()::text,$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,
                $12 AT TIME ZONE 'UTC',$12,$13 AT TIME ZONE 'UTC',$13,0,now() AT TIME ZONE 'UTC',now()
            WHERE NOT EXISTS(SELECT 1 FROM existing) RETURNING *
        ) SELECT {projection} FROM (SELECT * FROM updated UNION ALL SELECT * FROM inserted) r"#,
    );
    let purged = current.purge_metadata.is_some();
    let revision = current.revision;
    let (input, output, ground_truth, metadata, error) = match current.purge_metadata {
        Some(purge) => (Value::Null, None, None, Some(purge), None),
        None => {
            let (output, error) = match execution.outcome {
                Some(Ok(output)) => (Some(output), None),
                Some(Err(error)) => (None, Some(serde_json::json!({"message":error.to_string()}))),
                None => {
                    return Err(sqlx::Error::Protocol(
                        "Missing targeted execution outcome".to_owned(),
                    ));
                }
            };
            (
                revision.input,
                output,
                revision.ground_truth,
                revision.metadata,
                error,
            )
        }
    };
    sqlx::query_scalar(&query)
        .bind(key.experiment)
        .bind(key.item)
        .bind(attempt)
        .bind(revision.version)
        .bind(Json(input))
        .bind(output.map(Json))
        .bind(ground_truth.map(Json))
        .bind(metadata.map(Json))
        .bind(error.map(Json))
        .bind(
            current
                .binding
                .organization_id
                .or(current.binding.dataset_organization_id),
        )
        .bind(current.binding.project_id.or(current.binding.dataset_project_id))
        .bind(execution.started_at)
        .bind(execution.completed_at)
        .bind(purged)
        .fetch_one(&mut **tx)
        .await
}
