use std::{collections::BTreeMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction, types::Json};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, timeout},
};
use uuid::Uuid;

use super::super::{
    request_auth::RequestAuth,
    route_dispatch_supervisor::{self, PumpOutcome},
    stored_judge_runtime::{
        self, ExperimentJudges, ExperimentJudgment, ExperimentScore, StoredJudgeConfig,
    },
};

const DB_BUDGET: Duration = Duration::from_secs(2);
const WORK_BUDGET: Duration = Duration::from_secs(10);
const LEASE_SECONDS: i32 = 15;
const MAX_AGE_SECONDS: i32 = 60;
const RESPONSE_BUDGET: Duration = Duration::from_secs(14);
const RESPONSE_POLL: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub(crate) struct ScoringRuntime {
    config: StoredJudgeConfig,
    wake: Arc<Notify>,
    settled: Arc<Notify>,
}

impl ScoringRuntime {
    pub(crate) const DRAIN_BUDGET: Duration = Duration::from_secs(7);

    pub(crate) fn new(config: StoredJudgeConfig) -> Self {
        Self {
            config,
            wake: Arc::default(),
            settled: Arc::default(),
        }
    }

    pub(super) fn config(&self) -> &StoredJudgeConfig {
        &self.config
    }

    pub(super) fn enabled(&self) -> bool {
        self.config.enabled()
    }

    pub(crate) async fn run(self, pool: PgPool, shutdown: watch::Receiver<bool>) -> u64 {
        route_dispatch_supervisor::run(&self.wake, shutdown.clone(), || {
            self.pump(&pool, shutdown.clone())
        })
        .await
    }

    async fn pump(
        &self,
        pool: &PgPool,
        mut shutdown: watch::Receiver<bool>,
    ) -> sqlx::Result<PumpOutcome> {
        if database(expire_one(pool)).await? {
            self.settled.notify_waiters();
            return Ok(PumpOutcome::Settled);
        }
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return Ok(PumpOutcome::Idle(None));
        }
        let claim_id = Uuid::new_v4();
        let token = claim_id.to_string();
        let Some(job) = database(claim(pool, &token, self.enabled())).await? else {
            return Ok(PumpOutcome::Idle(None));
        };
        let judged = tokio::select! {
            biased;
            () = async { drop(shutdown.wait_for(|stopped| *stopped).await) } => {
                database(release(pool, &job.id, &token)).await?;
                return Ok(PumpOutcome::Idle(None));
            }
            judged = timeout(WORK_BUDGET, self.evaluate(pool, &job)) => judged,
        };
        let judged = match judged {
            Ok(judged) => judged,
            Err(_) => ExperimentJudgment::failed(),
        };
        database(finish(pool, &job, &token, judged)).await?;
        self.settled.notify_waiters();
        Ok(PumpOutcome::Settled)
    }

    async fn evaluate(&self, pool: &PgPool, job: &Claimed) -> ExperimentJudgment {
        stored_judge_runtime::judge_experiment(
            pool,
            &self.config,
            &job.experiment(),
            &job.scorer_ids,
            job.scorer_versions.as_ref().map(|versions| &versions.0),
            Instant::now() + WORK_BUDGET,
        )
        .await
    }

    pub(super) async fn wait(&self, pool: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
        self.wake.notify_one();
        match timeout(RESPONSE_BUDGET, self.await_terminal(pool, id)).await {
            Ok(result) => result,
            Err(_) => Ok(None),
        }
    }

    async fn await_terminal(&self, pool: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
        loop {
            let changed = self.settled.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let scores: Option<Option<Value>> = sqlx::query_scalar(
                r#"SELECT scores FROM scarlett_experiment_scorer_jobs WHERE id=$1"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            match scores {
                Some(None) => (),
                Some(Some(scores)) => return Ok(Some(scores)),
                None => return Ok(None),
            }
            tokio::select! {
                () = &mut changed => (),
                () = tokio::time::sleep(RESPONSE_POLL) => (),
            }
        }
    }
}

async fn database<T>(operation: impl Future<Output = sqlx::Result<T>>) -> sqlx::Result<T> {
    timeout(DB_BUDGET, operation)
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
}

async fn begin(pool: &PgPool) -> sqlx::Result<Transaction<'_, Postgres>> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    sqlx::query(
        "SELECT set_config('statement_timeout','1s',true),
                        set_config('lock_timeout','500ms',true),
                        set_config('idle_in_transaction_session_timeout','1s',true)",
    )
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

pub(super) async fn install(connection: &mut PgConnection) -> sqlx::Result<()> {
    for ddl in include_str!("../../../../../migrations/factory-experiment-scoring-schema.sql")
        .split(';')
        .map(str::trim)
        .filter(|ddl| !ddl.is_empty())
    {
        sqlx::query(ddl).execute(&mut *connection).await?;
    }
    Ok(())
}

pub(super) struct Admission<'a> {
    pub auth: &'a RequestAuth,
    pub project_id: &'a str,
    pub judges: ExperimentJudges,
    pub target_id: &'a str,
}

pub(super) struct ItemAttempt<'a> {
    pub dataset: &'a str,
    pub experiment: &'a str,
    pub item: &'a str,
    pub attempt: i32,
}

pub(super) async fn reconcile(
    tx: &mut PgConnection,
    key: ItemAttempt<'_>,
    result: &Value,
    admission: Option<Admission<'_>>,
) -> sqlx::Result<Option<String>> {
    let existing: Option<(String, String)> = sqlx::query_as(
        r#"SELECT id,fingerprint FROM scarlett_experiment_scorer_jobs
           WHERE "experimentId"=$1 AND "itemId"=$2 AND attempt=$3 FOR UPDATE"#,
    )
    .bind(key.experiment)
    .bind(key.item)
    .bind(key.attempt)
    .fetch_optional(&mut *tx)
    .await?;
    let spec = admission.filter(|_| !result["output"].is_null());
    let fingerprint = spec
        .as_ref()
        .map(|spec| fingerprint(spec, result))
        .transpose()?;
    if let Some((id, old_fingerprint)) = existing {
        if fingerprint.as_ref() == Some(&old_fingerprint) {
            return Ok(Some(id));
        }
        discard_jobs(tx, None, None, None, Some(&id)).await?;
    }
    let Some((spec, fingerprint)) = spec.zip(fingerprint) else {
        return Ok(None);
    };
    insert(tx, key, result, spec, fingerprint).await.map(Some)
}

fn fingerprint(spec: &Admission<'_>, result: &Value) -> sqlx::Result<String> {
    let mut digest = Sha256::new();
    serde_json::to_writer(
        &mut HashWriter(&mut digest),
        &(
            &result["id"],
            &result["input"],
            &result["output"],
            &result["groundTruth"],
            &spec.judges.ids,
            &spec.judges.versions,
            spec.target_id,
            &spec.auth.org_id,
            spec.project_id,
            &spec.auth.user_id,
        ),
    )
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    Ok(format!("{:x}", digest.finalize()))
}

struct HashWriter<'a>(&'a mut Sha256);

impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn insert(
    tx: &mut PgConnection,
    key: ItemAttempt<'_>,
    result: &Value,
    spec: Admission<'_>,
    fingerprint: String,
) -> sqlx::Result<String> {
    sqlx::query_scalar(
        r#"INSERT INTO scarlett_experiment_scorer_jobs
           (id,"experimentId","itemId",attempt,"resultId","datasetId","targetId","scorerIds",
            "scorerVersions","organizationId","projectId","userId",fingerprint)
           VALUES (gen_random_uuid()::text,$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) RETURNING id"#,
    )
    .bind(key.experiment)
    .bind(key.item)
    .bind(key.attempt)
    .bind(result["id"].as_str())
    .bind(key.dataset)
    .bind(spec.target_id)
    .bind(Json(&spec.judges.ids))
    .bind(Json(&spec.judges.versions))
    .bind(&spec.auth.org_id)
    .bind(spec.project_id)
    .bind(&spec.auth.user_id)
    .bind(fingerprint)
    .fetch_one(tx)
    .await
}

pub(super) async fn discard(
    tx: &mut PgConnection,
    dataset: Option<&str>,
    experiment: Option<&str>,
    item: Option<&str>,
) -> sqlx::Result<()> {
    discard_jobs(tx, dataset, experiment, item, None).await
}

async fn discard_jobs(
    tx: &mut PgConnection,
    dataset: Option<&str>,
    experiment: Option<&str>,
    item: Option<&str>,
    id: Option<&str>,
) -> sqlx::Result<()> {
    const MATCH_JOB: &str = r#" WHERE ($1::text IS NULL OR "datasetId"=$1)
        AND ($2::text IS NULL OR "experimentId"=$2)
        AND ($3::text IS NULL OR "itemId"=$3)
        AND ($4::text IS NULL OR id=$4)"#;
    let lock = format!(
        "SELECT count(*) FROM (SELECT id FROM scarlett_experiment_scorer_jobs {MATCH_JOB} ORDER BY id FOR UPDATE) locked"
    );
    if sqlx::query_scalar::<_, i64>(&lock)
        .bind(dataset)
        .bind(experiment)
        .bind(item)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
        == 0
    {
        return Ok(());
    }
    let discard = format!(
        r#"WITH jobs AS (DELETE FROM scarlett_experiment_scorer_jobs {MATCH_JOB} RETURNING "scoreIds")
        DELETE FROM public.scarlett_scorers WHERE id IN (SELECT unnest("scoreIds") FROM jobs)"#
    );
    sqlx::query(&discard)
        .bind(dataset)
        .bind(experiment)
        .bind(item)
        .bind(id)
        .execute(tx)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Claimed {
    id: String,
    experiment_id: String,
    item_id: String,
    dataset_id: String,
    target_id: String,
    user_id: String,
    org_id: String,
    project_id: String,
    attempt: i32,
    scorer_ids: Json<Vec<String>>,
    scorer_versions: Option<Json<BTreeMap<String, String>>>,
    input: Value,
    output: Option<Value>,
    ground_truth: Option<Value>,
    expires_at: DateTime<Utc>,
}

impl Claimed {
    fn experiment(&self) -> ExperimentScore<'_> {
        ExperimentScore {
            org_id: &self.org_id,
            user_id: &self.user_id,
            project_id: &self.project_id,
            experiment_id: &self.experiment_id,
            item_id: &self.item_id,
            dataset_id: &self.dataset_id,
            target_id: &self.target_id,
            attempt: self.attempt,
            input: &self.input,
            reference: self.ground_truth.as_ref().map_or(&Value::Null, |v| v),
            output: match &self.output {
                Some(output) => output,
                None => &Value::Null,
            },
        }
    }
}

async fn expire_one(pool: &PgPool) -> sqlx::Result<bool> {
    let mut tx = begin(pool).await?;
    let expired = sqlx::query(
        r#"WITH next AS (SELECT id FROM scarlett_experiment_scorer_jobs
             WHERE (status='pending' OR (status='running' AND "leaseUntil"<=statement_timestamp()))
               AND "createdAt"<=statement_timestamp()-make_interval(secs=>$1::integer)
             ORDER BY "createdAt",id LIMIT 1 FOR UPDATE SKIP LOCKED)
           UPDATE scarlett_experiment_scorer_jobs j SET status='failed',
             scores=(SELECT COALESCE(jsonb_agg(jsonb_build_object('scorerId', ref, 'scorerName', ref,
                 'score', NULL, 'reason', NULL, 'error', 'Experiment scoring expired') ORDER BY ord), '[]')
                 FROM jsonb_array_elements_text(j."scorerIds") WITH ORDINALITY AS refs(ref,ord)),
             "claimToken"=NULL,"leaseUntil"=NULL,"updatedAt"=statement_timestamp()
           FROM next WHERE j.id=next.id"#,
    ).bind(MAX_AGE_SECONDS).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok(expired == 1)
}

async fn claim(pool: &PgPool, token: &str, models: bool) -> sqlx::Result<Option<Claimed>> {
    let mut tx = begin(pool).await?;
    let job = sqlx::query_as(
        r#"WITH next AS (SELECT id FROM scarlett_experiment_scorer_jobs
             WHERE (status='pending' OR (status='running' AND "leaseUntil"<=statement_timestamp()))
               AND "createdAt">statement_timestamp()-make_interval(secs=>$2::integer)
               AND ($4 OR "scorerIds" <@ $5::jsonb)
               AND EXISTS(SELECT 1 FROM scarlett_experiments e
                 WHERE e.id=scarlett_experiment_scorer_jobs."experimentId"
                   AND e."projectId"=scarlett_experiment_scorer_jobs."projectId"
                   AND e."organizationId"=scarlett_experiment_scorer_jobs."organizationId")
             ORDER BY "createdAt",id LIMIT 1 FOR UPDATE SKIP LOCKED),
           claimed AS (UPDATE scarlett_experiment_scorer_jobs j
             SET status='running',"claimToken"=$1,"updatedAt"=statement_timestamp(),
                 "leaseUntil"=statement_timestamp()+make_interval(secs=>$3::integer)
             FROM next WHERE j.id=next.id RETURNING j.*)
           SELECT j.id,j."experimentId" AS experiment_id,j."itemId" AS item_id,j.attempt,
             j."datasetId" AS dataset_id,j."targetId" AS target_id,j."userId" AS user_id,
             j."organizationId" AS org_id,j."projectId" AS project_id,
             j."scorerIds" AS scorer_ids,j."scorerVersions" AS scorer_versions,
             r.input,r.output,r."groundTruth" AS ground_truth,j."leaseUntil" AS expires_at
           FROM claimed j JOIN scarlett_experiment_results r ON r.id=j."resultId""#,
    )
    .bind(token)
    .bind(MAX_AGE_SECONDS)
    .bind(LEASE_SECONDS)
    .bind(models)
    .bind(Json(stored_judge_runtime::builtin::local_ids()))
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(job)
}

async fn release(pool: &PgPool, id: &str, token: &str) -> sqlx::Result<()> {
    let mut tx = begin(pool).await?;
    sqlx::query(
        r#"UPDATE scarlett_experiment_scorer_jobs SET status='pending',"claimToken"=NULL,
             "leaseUntil"=NULL,"updatedAt"=statement_timestamp() WHERE id=$1 AND "claimToken"=$2"#,
    )
    .bind(id)
    .bind(token)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

async fn finish(
    pool: &PgPool,
    job: &Claimed,
    token: &str,
    judged: ExperimentJudgment,
) -> sqlx::Result<()> {
    let mut tx = begin(pool).await?;
    let owned: Option<String> = sqlx::query_scalar(
        r#"SELECT id FROM scarlett_experiment_scorer_jobs
           WHERE id=$1 AND "claimToken"=$2 AND "leaseUntil"=$3 AND "leaseUntil">clock_timestamp()
           FOR UPDATE"#,
    )
    .bind(&job.id)
    .bind(token)
    .bind(job.expires_at)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        return tx.rollback().await;
    }
    let settled = judged
        .persist(&mut tx, &job.experiment(), &job.id, &job.scorer_ids)
        .await?;
    sqlx::query(
        r#"UPDATE scarlett_experiment_scorer_jobs SET status=$2,scores=$3,"scoreIds"=$4,
             "claimToken"=NULL,"leaseUntil"=NULL,"updatedAt"=statement_timestamp() WHERE id=$1"#,
    )
    .bind(&job.id)
    .bind(settled.status)
    .bind(settled.scores)
    .bind(settled.ids)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}
