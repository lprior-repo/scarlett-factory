use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{Postgres, Transaction, types::Json};

use super::super::super::{
    request_auth::RequestAuth, stored_judge_runtime::resolve_experiment_judges,
    contract::agent_api::stored_scope::StoredScope,
};
use super::super::{lock_dataset, lock_dataset_scoped};
use super::super::targeted_scoring::{self, Admission, ItemAttempt};
use super::{PgPool, Value, output_processor::ProcessorError};

#[derive(Clone, Copy)]
pub(in super::super) struct RunKey<'a> {
    pub dataset: &'a str,
    pub experiment: &'a str,
    pub item: &'a str,
}

#[derive(PartialEq, sqlx::FromRow)]
pub(in super::super) struct Binding {
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub pin: Option<i32>,
    pub(in super::super) organization_id: Option<String>,
    pub(in super::super) project_id: Option<String>,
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
pub(in super::super) struct Revision {
    pub(in super::super) version: i32,
    pub(in super::super) input: Value,
    ground_truth: Option<Value>,
    metadata: Option<Value>,
    pub(in super::super) context: Option<Value>,
    pub scorer_ids: Option<Value>,
}

pub(in super::super) struct Capture {
    pub(in super::super) binding: Binding,
    pub(in super::super) revision: Revision,
    pub(in super::super) dataset_scorer_ids: Option<Value>,
    pub(in super::super) purge_metadata: Option<Value>,
}

#[derive(Clone, Copy, Debug)]
pub(in super::super) enum Rejected {
    DatasetMissing,
    ExperimentMissing,
    Targetless,
    Terminal(&'static str),
    ItemMissing(Option<i32>),
    Changed,
    UnsupportedScoring,
    Managed,
}

pub(in super::super) struct Settled {
    pub result: Value,
    pub job_id: Option<String>,
}

impl Capture {
    pub(in super::super) fn scorer_ids(&self) -> Option<&Value> {
        if self.purge_metadata.is_some() {
            return None;
        }
        [
            self.binding.scorer_ids.as_ref(),
            self.revision.scorer_ids.as_ref(),
            self.dataset_scorer_ids.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find(|value| !value.is_null())
        .filter(|value| !value.as_array().is_some_and(Vec::is_empty))
    }

    fn changed_since(&self, captured: &Self) -> bool {
        self.binding != captured.binding
            || self.revision.version != captured.revision.version
            || (self.purge_metadata.is_none()
                && (self.revision != captured.revision
                    || self.dataset_scorer_ids != captured.dataset_scorer_ids
                    || captured.purge_metadata.is_some()))
    }
}

pub(in super::super) type Inspection<T> = sqlx::Result<Result<T, Rejected>>;


async fn inspect(tx: &mut Transaction<'_, Postgres>, key: RunKey<'_>, scope: Option<&StoredScope>) -> Inspection<Capture> {
    let Some(parent) = lock_experiment(tx, key, scope).await? else {
        return Ok(Err(Rejected::ExperimentMissing));
    };
    let binding = parent.binding;
    if binding.target_type.is_none() || binding.target_id.is_none() {
        return Ok(Err(Rejected::Targetless));
    }
    match parent.status.as_str() {
        "completed" => return Ok(Err(Rejected::Terminal("completed"))),
        "failed" => return Ok(Err(Rejected::Terminal("failed"))),
        "cancelled" => return Ok(Err(Rejected::Terminal("cancelled"))),
        _ => {}
    }
    let Some(revision) = load_revision(tx, key, binding.pin).await? else {
        return Ok(Err(Rejected::ItemMissing(binding.pin)));
    };
    let purge_metadata = sqlx::query_scalar(
        r#"SELECT metadata FROM scarlett_dataset_items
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
    scope: Option<&StoredScope>,
) -> sqlx::Result<Option<Parent>> {
    sqlx::query_as(
        r#"SELECT e."targetType" AS target_type,e."targetId" AS target_id,e.status,
                  e."datasetVersion" AS pin,e."createdAt" AS created_at,e."agentVersion" AS agent_version,
                  e."scorerIds" AS scorer_ids,e."scorerVersions" AS scorer_versions,
                  e."organizationId" AS organization_id,e."projectId" AS project_id,
                  d."organizationId" AS dataset_organization_id,d."projectId" AS dataset_project_id,
                  d."scorerIds" AS dataset_scorer_ids,
                  d."createdAt"::timestamp AS dataset_created_at
           FROM scarlett_experiments e JOIN scarlett_datasets d ON d.id=e."datasetId"
           WHERE e.id=$1 AND e."datasetId"=$2
             AND ($3::text IS NULL OR (e."organizationId"=$3 AND e."projectId"=$4))
           FOR UPDATE OF e"#,
    )
    .bind(key.experiment)
    .bind(key.dataset)
    .bind(scope.map(StoredScope::org_id))
    .bind(scope.map(StoredScope::project_key))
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
           FROM scarlett_dataset_items WHERE id=$1 AND "datasetId"=$2 AND NOT "isDeleted"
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

pub(in super::super) async fn capture(pool: &PgPool, key: RunKey<'_>) -> Inspection<Capture> {
    let mut tx = pool.begin().await?;
    if !lock_dataset(&mut tx, key.dataset).await? {
        tx.rollback().await?;
        return Ok(Err(Rejected::DatasetMissing));
    }
    let captured = inspect(&mut tx, key, None).await?;
    tx.commit().await?;
    Ok(captured)
}

pub(super) async fn capture_manual(pool: &PgPool, key: RunKey<'_>, scope: &StoredScope) -> Inspection<Capture> {
    let mut tx = pool.begin().await?;
    if !lock_dataset_scoped(&mut tx, key.dataset, scope).await? {
        tx.rollback().await?;
        return Ok(Err(Rejected::DatasetMissing));
    }
    let managed = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs j JOIN scarlett_experiments e ON e.id=j."experimentId"
        WHERE j."datasetId"=$1 AND j."experimentId"=$2 AND e."organizationId"=$3 AND e."projectId"=$4
    )"#,
    )
    .bind(key.dataset)
    .bind(key.experiment)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .fetch_one(&mut *tx)
    .await?;
    if managed {
        tx.rollback().await?;
        return Ok(Err(Rejected::Managed));
    }
    match inspect(&mut tx, key, Some(scope)).await? {
        Ok(capture) => {
            tx.commit().await?;
            Ok(Ok(capture))
        }
        Err(rejection) => {
            tx.commit().await?;
            Ok(Err(rejection))
        }
    }
}

pub(in super::super) struct Execution {
    pub(in super::super) started_at: DateTime<Utc>,
    pub(in super::super) completed_at: DateTime<Utc>,
    pub(in super::super) outcome: Option<Result<Value, ProcessorError>>,
    pub(in super::super) retries: i32,
}

pub(in super::super) async fn settle_managed(
    pool: &PgPool,
    key: RunKey<'_>,
    claim_token: &str,
    attempt: i32,
    job_id: &str,
    captured: &Capture,
    execution: Execution,
    admission: Option<Admission<'_>>,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    if !lock_dataset(&mut tx, key.dataset).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let current = match inspect(&mut tx, key, None).await? {
        Ok(current) => current,
        Err(_) => {
            tx.rollback().await?;
            return Ok(false);
        }
    };
    if current.changed_since(captured) {
        tx.rollback().await?;
        return Ok(false);
    }
    let succeeded = execution.outcome.as_ref().is_some_and(Result::is_ok);
    let completed_at = execution.completed_at;
    let Some(claim_attempt) = attempt.checked_add(1) else {
        tx.rollback().await?;
        return Ok(false);
    };
    let acked = sqlx::query_scalar::<_, String>(
        r#"UPDATE scarlett_dataset_run_jobs
           SET status=$4,"claimToken"=NULL,"leaseUntil"=NULL,"updatedAt"=statement_timestamp()
           WHERE id=$1 AND "claimToken"=$2 AND attempt=$3 AND "leaseUntil">statement_timestamp() AND status='running'
           RETURNING id"#,
    )
    .bind(job_id)
    .bind(claim_token)
    .bind(claim_attempt)
    .bind(if succeeded { "succeeded" } else { "failed" })
    .fetch_optional(&mut *tx)
    .await?;
    if acked.is_none() {
        tx.rollback().await?;
        return Ok(false);
    }
    let result = write_result(&mut tx, key, attempt, current, execution).await?;
    if admission.is_some() {
        targeted_scoring::reconcile(&mut tx, ItemAttempt {
            dataset: key.dataset,
            experiment: key.experiment,
            item: key.item,
            attempt,
        }, &result, admission).await?;
    }
    sqlx::query(
        r#"WITH counts AS (
              SELECT count(*) FILTER (WHERE status='succeeded')::integer AS succeeded,
                     count(*) FILTER (WHERE status='failed')::integer AS failed,
                     count(*) FILTER (WHERE status IN ('succeeded','failed'))::integer AS done,
                     count(*)::integer AS total
              FROM scarlett_dataset_run_jobs WHERE "experimentId"=$1
          )
          UPDATE scarlett_experiments e
          SET "succeededCount"=counts.succeeded,"failedCount"=counts.failed,
              "skippedCount"=0,
              status=CASE WHEN counts.done=counts.total THEN 'completed' ELSE 'running' END,
              "completedAt"=CASE WHEN counts.done=counts.total THEN $2::timestamptz AT TIME ZONE 'UTC' ELSE NULL END,
              "completedAtZ"=CASE WHEN counts.done=counts.total THEN $2::timestamptz AT TIME ZONE 'UTC' ELSE NULL END,
              "updatedAt"=$2::timestamptz AT TIME ZONE 'UTC',"updatedAtZ"=$2::timestamptz AT TIME ZONE 'UTC'
          FROM counts WHERE e.id=$1 AND e.status='running'"#,
    )
    .bind(key.experiment)
    .bind(completed_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn settle(
    pool: &PgPool,
    key: RunKey<'_>,
    attempt: i32,
    captured: Capture,
    execution: Execution,
    scope: &StoredScope,
    auth: Option<&RequestAuth>,
) -> Inspection<Settled> {
    let mut tx = pool.begin().await?;
    if !lock_dataset_scoped(&mut tx, key.dataset, scope).await? {
        tx.rollback().await?;
        return Ok(Err(Rejected::DatasetMissing));
    }
    let current = match inspect(&mut tx, key, Some(scope)).await? {
        Ok(current) => current,
        Err(rejection) => {
            tx.rollback().await?;
            return Ok(Err(rejection));
        }
    };
    if sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs
        WHERE "datasetId"=$1 AND "experimentId"=$2)"#,
    )
    .bind(key.dataset)
    .bind(key.experiment)
    .fetch_one(&mut *tx)
    .await?
    {
        tx.rollback().await?;
        return Ok(Err(Rejected::Managed));
    }
    if current.changed_since(&captured) {
        tx.rollback().await?;
        return Ok(Err(Rejected::Changed));
    }
    let target_id = current.binding.target_id.clone();
    let admission = if let Some(references) = current.scorer_ids() {
        let Some(auth) = auth else {
            tx.rollback().await?;
            return Ok(Err(Rejected::UnsupportedScoring));
        };
        let Some(target_id) = target_id.as_deref() else {
            tx.rollback().await?;
            return Ok(Err(Rejected::UnsupportedScoring));
        };
        let judges = resolve_experiment_judges(
            &mut tx,
            scope,
            references,
            current.binding.scorer_versions.as_ref(),
        )
        .await?;
        let Some(judges) = judges else {
            tx.rollback().await?;
            return Ok(Err(Rejected::UnsupportedScoring));
        };
        Some(Admission {
            auth,
            project_id: scope.project_key(),
            judges,
            target_id,
        })
    } else {
        None
    };
    let result = write_result(&mut tx, key, attempt, current, execution).await?;
    let job_id = targeted_scoring::reconcile(
        &mut tx,
        ItemAttempt {
            dataset: key.dataset,
            experiment: key.experiment,
            item: key.item,
            attempt,
        },
        &result,
        admission,
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(Settled { result, job_id }))
}

pub(in super::super) fn experiment_result_projection(target: &str) -> String {
    let started = utc_result_date("startedAt");
    let completed = utc_result_date("completedAt");
    let created = utc_result_date("createdAt");
    format!(
        r#"(to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt'-'organizationId'-'projectId')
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

async fn write_result(
    tx: &mut Transaction<'_, Postgres>,
    key: RunKey<'_>,
    attempt: i32,
    current: Capture,
    execution: Execution,
) -> sqlx::Result<Value> {
    sqlx::query("SET LOCAL TIME ZONE 'UTC'")
        .execute(&mut **tx)
        .await?;
    let projection = experiment_result_projection(match current.binding.target_type.as_deref() {
        Some("agent") => "'agent'::text",
        Some("agent-controller") => "'agent-controller'::text",
        Some("scorer") => "'scorer'::text",
        _ => "'workflow'::text",
    });
    let query = format!(
        r#"WITH existing AS (
            SELECT id FROM scarlett_experiment_results
            WHERE "experimentId"=$1 AND "itemId"=$2 AND COALESCE(attempt,0)=$3
            ORDER BY attempt NULLS LAST,"createdAt",id LIMIT 1 FOR UPDATE
        ), updated AS (
            UPDATE scarlett_experiment_results
            SET "itemDatasetVersion"=$4,input=$5,output=$6,"groundTruth"=$7,metadata=$8,error=$9,
                "organizationId"=$10,"projectId"=$11,
                "startedAt"=$12::timestamptz AT TIME ZONE 'UTC',"startedAtZ"=$12,
                "completedAt"=$13::timestamptz AT TIME ZONE 'UTC',"completedAtZ"=$13,
                "retryCount"=$15,attempt=$3,"traceId"=NULL,status=NULL,tags=NULL,"toolMockReport"=NULL,
                comment=CASE WHEN $14 THEN NULL ELSE comment END
            WHERE id=(SELECT id FROM existing) RETURNING *
        ), inserted AS (
            INSERT INTO scarlett_experiment_results (
                id,"experimentId","itemId",attempt,"itemDatasetVersion",input,output,"groundTruth",metadata,error,
                "organizationId","projectId","startedAt","startedAtZ","completedAt","completedAtZ","retryCount","createdAt","createdAtZ"
            ) SELECT gen_random_uuid()::text,$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,
                $12 AT TIME ZONE 'UTC',$12,$13 AT TIME ZONE 'UTC',$13,$15,now() AT TIME ZONE 'UTC',now()
            WHERE NOT EXISTS(SELECT 1 FROM existing) RETURNING *
        ) SELECT {projection} FROM (SELECT * FROM updated UNION ALL SELECT * FROM inserted) r"#,
    );
    let purged = current.purge_metadata.is_some();
    let revision = &current.revision;
    let (input, output, ground_truth, metadata, error) = match &current.purge_metadata {
        Some(purge) => (&Value::Null, None, None, Some(purge), None),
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
                &revision.input,
                output,
                revision.ground_truth.as_ref(),
                revision.metadata.as_ref(),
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
                .as_deref()
                .or(current.binding.dataset_organization_id.as_deref()),
        )
        .bind(
            current
                .binding
                .project_id
                .as_deref()
                .or(current.binding.dataset_project_id.as_deref()),
        )
        .bind(execution.started_at)
        .bind(execution.completed_at)
        .bind(purged)
        .bind(execution.retries)
        .fetch_one(&mut **tx)
        .await
}
