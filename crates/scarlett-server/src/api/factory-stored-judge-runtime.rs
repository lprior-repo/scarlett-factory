use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use rig_core::completion::{
    CacheRetention, CompletionRequest, GenerationOptions, Message, OnUnsupported,
};
use rig_core::providers::openai::OpenAIConfig;
use rig_core::schemars::Schema;
use rig_core::wire::{Body, Mode, Wire};
use rig_reqwest::reqwest::{self, Client, Url, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool, types::Json};
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};
use uuid::{Builder, Uuid};

use super::factory_request_auth::RequestAuth;
use super::factory_scarlett_api_agent_generate::{scoring::ScoringInput, valid_model_id};

#[path = "factory-stored-judge-experiment.rs"]
mod experiment;
pub(super) use experiment::{
    ExperimentJudges, ExperimentJudgment, ExperimentScore, judge_experiment,
    published_experiment_pins, resolve_experiment_judges,
};

const MAX_REFERENCES: usize = 8;
const MAX_JUDGES: usize = 4;
const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_REPLY_BYTES: usize = 32 * 1024;
const TOTAL_BUDGET: Duration = Duration::from_secs(10);
const MODEL_TIMEOUT: Duration = Duration::from_secs(4);
const DB_STATEMENT_LIMIT_MS: u128 = 1_000;
const DB_LOCK_LIMIT_MS: u128 = 500;
const DB_CLEANUP_MARGIN: Duration = Duration::from_millis(100);
static ADMISSION: Semaphore = Semaphore::const_new(4);

#[derive(Clone, Default)]
pub struct StoredJudgeConfig(Option<Arc<Gateway>>);

struct Gateway {
    endpoint: Url,
    authorization: header::HeaderValue,
    client: Client,
}

impl StoredJudgeConfig {
    pub fn from_process_env() -> Self {
        Self::from_launch(crate::launch_environment::var)
    }

    fn from_launch(get: impl Fn(&str) -> Option<String>) -> Self {
        if !matches!(
            get("SCARLETT_STORED_JUDGE_RUNTIME").as_deref(),
            Some("on" | "1")
        ) {
            return Self::default();
        }
        let result = (|| {
            let base = get("SCARLETT_STORED_JUDGE_URL")
                .map(|base| base.trim().to_owned())
                .filter(|base| !base.is_empty())
                .ok_or("missing stored judge endpoint base")?;
            let key = get("SCARLETT_STORED_JUDGE_KEY")
                .filter(|key| !key.is_empty())
                .ok_or("missing stored judge key")?;
            Self::gateway(&base, &key)
        })();
        match result {
            Ok(config) => config,
            Err(reason) => {
                tracing::warn!(reason, "stored judge runtime disabled");
                Self::default()
            }
        }
    }

    pub(super) fn gateway(base: &str, key: &str) -> Result<Self, &'static str> {
        let endpoint = completion_endpoint(base).ok_or("invalid gateway base")?;
        if key.is_empty() || key.bytes().any(|byte| !byte.is_ascii_graphic()) {
            return Err("invalid gateway key");
        }
        let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| "invalid gateway key")?;
        authorization.set_sensitive(true);
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(MODEL_TIMEOUT)
            .build()
            .map_err(|_| "gateway client unavailable")?;
        Ok(Self(Some(Arc::new(Gateway {
            endpoint,
            authorization,
            client,
        }))))
    }

    pub(super) fn enabled(&self) -> bool {
        self.0.is_some()
    }
}

fn completion_endpoint(base: &str) -> Option<Url> {
    let mut url = Url::parse(base).ok()?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    if url.host_str().is_none()
        || !(url.scheme() == "https" || (loopback && url.scheme() == "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let root = path.strip_suffix("/v1").unwrap_or(path);
    if root.ends_with("/v1") || path.ends_with("/chat/completions") {
        return None;
    }
    let endpoint_path = format!("{root}/v1/chat/completions");
    url.set_path(&endpoint_path);
    Some(url)
}

#[derive(sqlx::FromRow)]
struct Definition {
    id: String,
    version_id: String,
    name: String,
    description: Option<String>,
    scorer_type: String,
    model: Value,
    instructions: String,
    score_range: Option<Value>,
    default_sampling: Option<Value>,
}

pub(super) struct TraceScorer {
    definition: Definition,
    gateway: Arc<Gateway>,
    model: String,
    range: (f64, f64),
}

pub(super) struct TraceScoreTarget {
    pub job_id: String,
    pub trace_id: String,
    pub span_id: Option<String>,
}

pub(super) fn trace_scorer_id(scorer: &TraceScorer) -> &str {
    &scorer.definition.id
}

#[derive(sqlx::FromRow)]
struct TraceSpan {
    trace_id: String,
    span_id: String,
    span_type: String,
    entity_type: Option<String>,
    entity_id: Option<String>,
    entity_name: Option<String>,
    resource_id: Option<String>,
    input: Value,
    output: Value,
}

struct TraceScoreWrite<'a> {
    auth: &'a RequestAuth,
    span: &'a TraceSpan,
    definition: &'a Definition,
    judged: &'a JudgeOutput,
    usage: Option<Value>,
}

impl Definition {
    fn model(&self) -> Option<&str> {
        if self.model["provider"].as_str() != Some("openai") {
            return None;
        }
        let model = self.model["name"].as_str()?;
        valid_model_id(model).then_some(model)
    }

    fn range(&self) -> Option<(f64, f64)> {
        let Some(range) = self.score_range.as_ref().filter(|range| !range.is_null()) else {
            return Some((0.0, 1.0));
        };
        let range = range.as_object()?;
        let min = range.get("min").map_or(Some(0.0), Value::as_f64)?;
        let max = range.get("max").map_or(Some(1.0), Value::as_f64)?;
        (min.is_finite() && max.is_finite() && min <= max).then_some((min, max))
    }

    fn score_metadata(&self) -> Value {
        let name = if self.name.trim().is_empty() {
            &self.id
        } else {
            &self.name
        };
        let fallback = || format!("Custom LLM judge scorer: {name}");
        let description = self
            .description
            .as_deref()
            .filter(|value| !value.trim().is_empty());
        json!({
            "id": self.id, "name": name, "type": "agent", "hasJudge": true,
            "description": description.map_or_else(fallback, str::to_owned),
        })
    }
}

#[derive(Clone, Copy)]
struct Database<'a> {
    pool: &'a PgPool,
    deadline: Instant,
}

impl Database<'_> {
    async fn run<T>(
        self,
        operation: impl AsyncFnOnce(&mut PgConnection) -> Result<T, sqlx::Error>,
    ) -> Result<T, sqlx::Error> {
        let mut connection = self.pool.acquire().await?;
        connection.close_on_drop();
        let mut tx = connection.begin().await?;
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        let statement_ms = remaining
            .saturating_sub(DB_CLEANUP_MARGIN)
            .as_millis()
            .min(DB_STATEMENT_LIMIT_MS);
        if statement_ms == 0 {
            return Err(sqlx::Error::PoolTimedOut);
        }
        let lock_ms = statement_ms.min(DB_LOCK_LIMIT_MS);
        sqlx::query(
            "SELECT set_config('statement_timeout', $1, true),
                    set_config('lock_timeout', $2, true),
                    set_config('idle_in_transaction_session_timeout', $1, true)",
        )
        .bind(format!("{statement_ms}ms"))
        .bind(format!("{lock_ms}ms"))
        .execute(&mut *tx)
        .await?;
        let result = operation(&mut tx).await;
        if result.is_ok() {
            tx.commit().await?;
        } else if tx.rollback().await.is_err() {
            return result;
        }
        connection.return_to_pool().await;
        result
    }
}

enum VersionSelection<'a> {
    ActiveOrPinned(Option<&'a Value>),
    Exact(&'a str),
}

async fn resolve(
    connection: &mut PgConnection,
    org: &str,
    project: Option<&str>,
    reference: &str,
    selection: VersionSelection<'_>,
) -> Result<Option<Definition>, sqlx::Error> {
    let (pins, exact_version) = match selection {
        VersionSelection::ActiveOrPinned(pins) => (pins, None),
        VersionSelection::Exact(version) => (None, Some(version)),
    };
    let mut matches = sqlx::query_as::<_, Definition>(
        r#"SELECT d.id, v.id AS version_id, v.name, v.description, v.type AS scorer_type, v.model, v.instructions, v."scoreRange" AS score_range,
                  v."defaultSampling" AS default_sampling
           FROM public.scarlett_scorer_definitions d
           JOIN public.scarlett_scorer_definition_versions v
             ON v.id = COALESCE($4::text, $3::jsonb->>d.id, $3::jsonb->>$2::text, d."activeVersionId")
             AND v."scorerDefinitionId" = d.id
           WHERE d."organizationId" = $1 AND d."projectId" IS NOT DISTINCT FROM $5 AND d.status = 'published'
             AND v.type = 'llm-judge' AND (d.id = $2 OR ($4::text IS NULL AND v.name = $2))
             AND v.model->>'provider' = 'openai' AND octet_length(v.model::text) <= 2048
             AND octet_length(d.id) <= 256 AND octet_length(v.name) <= 256
             AND coalesce(octet_length(v.description), 0) <= 4096
             AND octet_length(v.instructions) <= 8192 AND btrim(v.instructions) <> ''
             AND coalesce(octet_length(v."scoreRange"::text), 0) <= 1024
             AND coalesce(octet_length(v."defaultSampling"::text), 0) <= 1024
           ORDER BY (d.id = $2) DESC, d.id
           LIMIT 2"#,
    )
    .bind(org)
    .bind(reference)
    .bind(pins)
    .bind(exact_version)
    .bind(project)
    .fetch_all(connection)
    .await?
    .into_iter();
    let first = matches.next();
    Ok(first.filter(|first| first.id == reference || matches.next().is_none()))
}

pub(super) async fn resolve_trace_scorer(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    org: &str,
    project: Option<&str>,
    reference: &str,
) -> Result<TraceScorer, TraceScorerError> {
    let deadline = Instant::now() + TOTAL_BUDGET;
    let database = Database { pool, deadline };
    let resolved = timeout_at(
        deadline,
        database.run(async |connection| {
            sqlx::query_as::<_, Definition>(
                r#"SELECT d.id, v.id AS version_id, v.name, v.description, v.type AS scorer_type,
                      v.model, v.instructions, v."scoreRange" AS score_range,
                      v."defaultSampling" AS default_sampling
               FROM public.scarlett_scorer_definitions d
               JOIN public.scarlett_scorer_definition_versions v
                 ON v.id = d."activeVersionId" AND v."scorerDefinitionId" = d.id
               WHERE d."organizationId" = $1 AND d."projectId" IS NOT DISTINCT FROM $3 AND d.status = 'published'
                 AND d.id = $2
                 AND octet_length(d.id) <= 256 AND octet_length(v.name) <= 256
                 AND coalesce(octet_length(v.description), 0) <= 4096
                 AND coalesce(octet_length(v.instructions), 0) <= 8192
                 AND coalesce(octet_length(v.model::text), 0) <= 2048
                 AND coalesce(octet_length(v."scoreRange"::text), 0) <= 1024
               LIMIT 1"#,
            )
            .bind(org)
            .bind(reference)
            .bind(project)
            .fetch_optional(connection)
            .await
        }),
    )
    .await
    .map_err(|_| TraceScorerError::Unavailable)?
    .map_err(|_| TraceScorerError::Storage)?;
    let definition = resolved.ok_or(TraceScorerError::NotFound)?;
    if !config.enabled() {
        return Err(TraceScorerError::Unavailable);
    }
    if definition.scorer_type != "llm-judge" {
        return Err(TraceScorerError::Unsupported);
    }
    let model = definition
        .model()
        .ok_or(TraceScorerError::Unsupported)?
        .to_owned();
    let range = definition.range().ok_or(TraceScorerError::Unsupported)?;
    if definition.instructions.trim().is_empty() {
        return Err(TraceScorerError::Unsupported);
    }
    let gateway = config.0.clone().ok_or(TraceScorerError::Unavailable)?;
    Ok(TraceScorer {
        definition,
        gateway,
        model,
        range,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TraceScorerError {
    Unavailable,
    NotFound,
    Unsupported,
    Storage,
}

pub(super) fn try_trace_scoring_admission() -> Result<tokio::sync::SemaphorePermit<'static>, ()> {
    ADMISSION.try_acquire().map_err(|_| ())
}

pub(super) async fn execute_trace_scoring(
    pool: PgPool,
    scorer: TraceScorer,
    auth: RequestAuth,
    targets: Vec<TraceScoreTarget>,
    _permit: tokio::sync::SemaphorePermit<'static>,
    owner_id: String,
) {
    let deadline = Instant::now() + TOTAL_BUDGET;
    let run = score_trace_targets(&pool, &scorer, &auth, targets, deadline, &owner_id);
    if timeout_at(deadline, run).await.is_err() {
        tracing::warn!("trace scoring budget expired; an in-flight score may have committed");
    }
}

async fn score_trace_targets(
    pool: &PgPool,
    scorer: &TraceScorer,
    auth: &RequestAuth,
    targets: Vec<TraceScoreTarget>,
    deadline: Instant,
    owner_id: &str,
) {
    use futures_util::{StreamExt, stream};
    let mut results = stream::iter(targets)
        .map(|target| score_one_trace(pool, scorer, auth, target, deadline, owner_id))
        .buffer_unordered(3);
    while let Some(result) = results.next().await {
        if let Err(reason) = result {
            tracing::warn!(reason, "Trace scoring target failed");
        }
    }
}

async fn score_one_trace(
    pool: &PgPool,
    scorer: &TraceScorer,
    auth: &RequestAuth,
    target: TraceScoreTarget,
    deadline: Instant,
    owner_id: &str,
) -> Result<(), &'static str> {
    use scarlett_runtime::pg::trace_score_jobs as jobs;
    match jobs::mark_running(pool, &target.job_id, owner_id).await {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(error) => {
            tracing::warn!(%error, job = %target.job_id, "Trace score job could not be claimed");
            return Err("Trace score job claim failed");
        }
    }
    let outcome = score_one_trace_inner(pool, scorer, auth, &target, deadline).await;
    match outcome {
        Ok(()) => {
            if let Err(error) = jobs::record_completed(pool, &target.job_id, owner_id).await {
                tracing::warn!(%error, "Trace score job completion was not recorded");
            }
        }
        Err(reason) => {
            if let Err(error) = jobs::record_failed(pool, &target.job_id, owner_id, reason).await {
                tracing::warn!(%error, "Trace score job failure was not recorded");
            }
            return Err(reason);
        }
    }
    Ok(())
}

async fn score_one_trace_inner(
    pool: &PgPool,
    scorer: &TraceScorer,
    auth: &RequestAuth,
    target: &TraceScoreTarget,
    deadline: Instant,
) -> Result<(), &'static str> {
    let database = Database { pool, deadline };
    let span = database
        .run(async |connection| {
            sqlx::query_as::<_, TraceSpan>(
                r#"SELECT s."traceId" AS trace_id, s."spanId" AS span_id,
                      s."spanType" AS span_type, s."entityType" AS entity_type,
                      s."entityId" AS entity_id, s."entityName" AS entity_name,
                      s."resourceId" AS resource_id,
                      COALESCE(s.input, 'null'::jsonb) AS input,
                      COALESCE(s.output, 'null'::jsonb) AS output
               FROM public.scarlett_ai_spans s
               WHERE s."traceId" = $1
                 AND (s."organizationId" IS NULL OR s."organizationId" = $3)
                 AND (s."userId" IS NULL OR s."userId" = $4)
                 AND (($2::text IS NOT NULL AND s."spanId" = $2)
                      OR ($2::text IS NULL AND s."parentSpanId" IS NULL))
               ORDER BY s."startedAt", s."spanId"
               LIMIT 1"#,
            )
            .bind(&target.trace_id)
            .bind(target.span_id.as_deref())
            .bind(&auth.org_id)
            .bind(&auth.user_id)
            .fetch_optional(connection)
            .await
        })
        .await
        .map_err(|_| "Trace lookup failed")?
        .ok_or("Trace or target span not found")?;
    let prompt = scoring_prompt(&span.input, &span.output)
        .map_err(|_| "Scoring prompt exceeds runtime limits")?;
    let (judged, usage) = timeout_at(
        deadline,
        evaluate(
            &scorer.gateway,
            &scorer.model,
            &scorer.definition.id,
            scorer.definition.instructions.trim(),
            &prompt,
            scorer.range,
        ),
    )
    .await
    .map_err(|_| "Trace scoring deadline expired")??;
    let id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let database = Database { pool, deadline };
    database
        .run(async |connection| {
            persist_trace_score(
                connection,
                &id,
                &run_id,
                TraceScoreWrite {
                    auth,
                    span: &span,
                    definition: &scorer.definition,
                    judged: &judged,
                    usage,
                },
            )
            .await
        })
        .await
        .map_err(|_| "Trace score persistence failed")?;
    Ok(())
}

fn span_entity_type(span_type: &str) -> Option<&'static str> {
    match span_type {
        "agent_run" => Some("agent"),
        "workflow_run" => Some("workflow_run"),
        "workflow_step" => Some("workflow_step"),
        "scorer_run" | "scorer_step" => Some("scorer"),
        "tool_call" | "mcp_tool_call" | "provider_tool_call" => Some("tool"),
        "rag_ingestion" => Some("rag_ingestion"),
        "processor_run" => Some("output_processor"),
        "classifier_evaluation" => Some("classifier"),
        "mcp_server_request" => Some("mcp_server"),
        _ => None,
    }
}

async fn persist_trace_score(
    connection: &mut PgConnection,
    id: &str,
    run_id: &str,
    write: TraceScoreWrite<'_>,
) -> Result<(), sqlx::Error> {
    let now = chrono::Utc::now();
    let mut metadata = serde_json::Map::new();
    if let Some(usage) = write.usage {
        metadata.insert("judgeUsage".into(), usage);
    }
    let evidence = json!({"score":write.judged.score,"reason":write.judged.reason.trim()});
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorers
           (id,"userId","organizationId","scorerId","entityId","entityType","runId","traceId","spanId",
            scorer,score,reason,input,output,entity,source,"projectId", "analyzeStepResult",metadata,
            "createdAt","updatedAt","createdAtZ","updatedAtZ")
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,'TEST',$16,$17,$18,$19,$19,$20,$20)"#,
    )
    .bind(id)
    .bind(&write.auth.user_id)
    .bind(&write.auth.org_id)
    .bind(&write.definition.id)
    .bind(write.span.entity_id.as_deref().or(write.span.entity_name.as_deref()).unwrap_or("unknown"))
    .bind(write.span.entity_type.as_deref().or_else(|| span_entity_type(&write.span.span_type)))
    .bind(run_id)
    .bind(&write.span.trace_id)
    .bind(&write.span.span_id)
    .bind(write.definition.score_metadata())
    .bind(write.judged.score)
    .bind(write.judged.reason.trim())
    .bind(Json(&write.span.input))
    .bind(Json(&write.span.output))
    .bind(json!({"traceId":write.span.trace_id,"spanId":write.span.span_id}))
    .bind(write.span.resource_id.as_deref())
    .bind(evidence)
    .bind((!metadata.is_empty()).then_some(Value::Object(metadata)))
    .bind(now.naive_utc())
    .bind(now)
    .execute(&mut *connection)
    .await?;
    let attached = sqlx::query(
        r#"UPDATE public.scarlett_ai_spans
           SET links = COALESCE(links, '[]'::jsonb) || jsonb_build_array(
               jsonb_build_object('type','score','scoreId',$3,'scorerId',$4,'score',$5,'createdAt',$6::timestamptz))
           WHERE "traceId"=$1 AND "spanId"=$2
             AND ("organizationId" IS NULL OR "organizationId"=$7)
             AND ("userId" IS NULL OR "userId"=$8)"#,
    )
    .bind(&write.span.trace_id)
    .bind(&write.span.span_id)
    .bind(id)
    .bind(&write.definition.id)
    .bind(write.judged.score)
    .bind(now)
    .bind(&write.auth.org_id)
    .bind(&write.auth.user_id)
    .execute(connection)
    .await?;
    if attached.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

pub(super) struct CompletedRun<'a> {
    pub auth: &'a RequestAuth,
    pub project: Option<&'a str>,
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub run_id: &'a str,
    pub thread_scope: Option<(&'a str, &'a str)>,
    pub trace_id: Option<&'a str>,
    pub parent_span_id: Option<&'a str>,
    pub input: &'a ScoringInput<'a>,
    pub output: &'a [Value],
}

pub(super) async fn score_generate_output(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    scorers: &serde_json::Map<String, Value>,
    run: &CompletedRun<'_>,
) {
    let Some(gateway) = &config.0 else {
        return;
    };
    if scorers.len() > MAX_REFERENCES {
        tracing::warn!("stored judges skipped: too many scorer references");
        return;
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        tracing::warn!("stored judges skipped: evaluation capacity exhausted");
        return;
    };
    let deadline = Instant::now() + TOTAL_BUDGET;
    let database = Database { pool, deadline };
    if timeout_at(deadline, score_requested(database, gateway, scorers, run))
        .await
        .is_err()
    {
        tracing::warn!("stored judge budget expired; an in-flight write may have committed");
    }
}

async fn score_requested(
    database: Database<'_>,
    gateway: &Gateway,
    scorers: &serde_json::Map<String, Value>,
    run: &CompletedRun<'_>,
) {
    let sampling_key = run.trace_id.unwrap_or(run.run_id);
    let mut seen = HashSet::new();
    let mut payload: Option<String> = None;
    for entry in scorers.values() {
        let Some(reference) = scorer_reference(entry) else {
            continue;
        };
        let definition = match database
            .run(async |connection| {
                resolve(
                    connection,
                    &run.auth.org_id,
                    run.project,
                    reference,
                    VersionSelection::ActiveOrPinned(None),
                )
                .await
            })
            .await
        {
            Ok(Some(definition)) => definition,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "stored judge lookup failed");
                break;
            }
        };
        if !sampled(
            entry.get("sampling"),
            definition.default_sampling.as_ref(),
            sampling_key,
        ) {
            continue;
        }
        let (Some(model), Some(range)) = (definition.model(), definition.range()) else {
            tracing::warn!("stored judge skipped: unsupported model or score range");
            continue;
        };
        if definition.instructions.trim().is_empty() {
            continue;
        }
        if !seen.insert(definition.id.as_str().to_owned()) {
            continue;
        }
        if payload.is_none() {
            payload = scoring_prompt(run.input, run.output).ok();
        }
        let Some(user) = payload.as_deref() else {
            tracing::warn!(
                "stored judges skipped: cannot encode scoring input/output within prompt budget"
            );
            break;
        };
        score_one(database, gateway, run, &definition, model, range, user).await;
        if seen.len() == MAX_JUDGES {
            break;
        }
    }
}

fn scorer_reference(entry: &Value) -> Option<&str> {
    if entry.get("filter").is_some_and(|filter| !filter.is_null()) {
        tracing::debug!("stored judge skipped: scorer predicates are unsupported");
        return None;
    }
    let reference = entry.get("scorer")?.as_str()?;
    (!reference.is_empty() && reference.len() <= 256).then_some(reference)
}

fn sampled(override_: Option<&Value>, default: Option<&Value>, key: &str) -> bool {
    let sampling = override_
        .filter(|sampling| !sampling.is_null())
        .or_else(|| default.filter(|sampling| !sampling.is_null()));
    match sampling {
        None => true,
        Some(sampling) => match sampling["type"].as_str() {
            Some("none") => true,
            Some("ratio") => sampling["rate"]
                .as_f64()
                .is_some_and(|rate| (0.0..=1.0).contains(&rate) && sample_value(key) < rate),
            _ => false,
        },
    }
}

fn sample_value(key: &str) -> f64 {
    let digest = Sha256::digest(key.as_bytes());
    let prefix = digest
        .iter()
        .take(6)
        .fold(0_u64, |value, &byte| (value << 8) | u64::from(byte));
    prefix as f64 / 281_474_976_710_656.0
}

#[derive(Default)]
struct Prompt(Vec<u8>);

impl Write for Prompt {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_PROMPT_BYTES - self.0.len() {
            return Err(io::Error::other("stored judge prompt too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn scoring_prompt(
    input: &impl serde::Serialize,
    output: &(impl serde::Serialize + ?Sized),
) -> io::Result<String> {
    let mut prompt = Prompt::default();
    prompt.write_all(b"Input: ")?;
    serde_json::to_writer(&mut prompt, input)?;
    prompt.write_all(b"\nOutput: ")?;
    serde_json::to_writer(&mut prompt, &output)?;
    String::from_utf8(prompt.0).map_err(io::Error::other)
}

#[derive(serde::Deserialize)]
struct JudgeOutput {
    score: f64,
    reason: String,
}

fn judge_cache_key(judge_id: &str, instructions: &str, (min, max): (f64, f64)) -> String {
    let mut hasher = Sha256::new();
    let min_bits = min.to_bits().to_string();
    let max_bits = max.to_bits().to_string();
    for field in [
        "stored-judge-cache-v1",
        judge_id,
        instructions,
        &min_bits,
        &max_bits,
    ] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    let mut key = String::with_capacity(6 + 32);
    key.push_str("judge-");
    for byte in &digest[..16] {
        let _ = write!(&mut key, "{byte:02x}");
    }
    key
}

fn judge_output_schema() -> Result<Schema, &'static str> {
    serde_json::from_value(json!({
        "title": "judge",
        "type": "object",
        "additionalProperties": false,
        "required": ["score", "reason"],
        "properties": {
            "score": {"type": "number"},
            "reason": {"type": "string"}
        }
    }))
    .map_err(|_| "invalid judge schema")
}

fn build_judge_request(
    model: &str,
    judge_id: &str,
    instructions: &str,
    user: &str,
    (min, max): (f64, f64),
) -> Result<(Value, String), &'static str> {
    let cache_key = judge_cache_key(judge_id, instructions, (min, max));
    let full_instructions =
        format!("{instructions}\n\nReturn a score between {min} and {max}, inclusive.");
    let request = CompletionRequest::new(Message::user(user))
        .preamble(full_instructions)
        .max_tokens(768)
        .output_schema(judge_output_schema()?)
        .options(
            GenerationOptions::default()
                .cache(CacheRetention::Long)
                .cache_key(cache_key.clone())
                .on_unsupported(OnUnsupported::Ignore),
        );
    let encoded = OpenAIConfig::new("judge")
        .chat(model)
        .encode(request, Mode::Unary)
        .map_err(|_| "judge request encoding failed")?;
    let Body::Bytes(bytes) = encoded.request.into_body() else {
        return Err("judge request encoding failed");
    };
    let mut body: Value =
        serde_json::from_slice(&bytes).map_err(|_| "judge request encoding failed")?;
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if message["role"] == "system"
                && let Some(parts) = message["content"].as_array()
            {
                message["content"] = parts
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<String>()
                    .into();
            }
        }
    }
    if let Some(schema) = body
        .pointer_mut("/response_format/json_schema/schema")
        .and_then(Value::as_object_mut)
    {
        schema.remove("title");
        schema.insert("required".to_owned(), json!(["score", "reason"]));
    }
    if body.get("prompt_cache_key").is_none() {
        body["prompt_cache_key"] = Value::String(cache_key.clone());
    }
    Ok((body, cache_key))
}

async fn evaluate(
    gateway: &Gateway,
    model: &str,
    judge_id: &str,
    instructions: &str,
    user: &str,
    range: (f64, f64),
) -> Result<(JudgeOutput, Option<Value>), &'static str> {
    let (min, max) = range;
    let (body, cache_key) = build_judge_request(model, judge_id, instructions, user, range)?;
    let response = gateway
        .client
        .post(gateway.endpoint.clone())
        .header(header::AUTHORIZATION, gateway.authorization.clone())
        .header("x-ai-deals-session", &cache_key)
        .json(&body)
        .send()
        .await
        .map_err(|_| "gateway request failed")?;
    if !response.status().is_success() {
        return Err("gateway returned unsuccessful status");
    }
    let mut reply = read_reply(response).await?;
    let choice = &reply["choices"][0];
    if choice["finish_reason"] != "stop" {
        return Err("judge output did not finish normally");
    }
    let content = choice["message"]["content"]
        .as_str()
        .ok_or("missing judge output")?;
    let output: JudgeOutput = serde_json::from_str(content).map_err(|_| "invalid judge output")?;
    if !(min..=max).contains(&output.score)
        || output.reason.trim().is_empty()
        || output.reason.contains('\0')
    {
        return Err("invalid judge score or reason");
    }
    let usage = reply
        .get_mut("usage")
        .filter(|usage| usage.is_object())
        .map(Value::take);
    Ok((output, usage))
}

async fn read_reply(mut response: reqwest::Response) -> Result<Value, &'static str> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_REPLY_BYTES as u64)
    {
        return Err("judge reply too large");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "judge reply unreadable")?
    {
        if chunk.len() > MAX_REPLY_BYTES - bytes.len() {
            return Err("judge reply too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid gateway reply")
}

async fn score_one(
    database: Database<'_>,
    gateway: &Gateway,
    run: &CompletedRun<'_>,
    definition: &Definition,
    model: &str,
    (min, max): (f64, f64),
    user: &str,
) {
    let id = score_id(run, &definition.id);
    let exists = database
        .run(async |connection| {
            sqlx::query_scalar::<_, bool>(
                r#"SELECT EXISTS(SELECT 1 FROM public.scarlett_scorers WHERE id = $1 AND "userId" = $2 AND "organizationId" = $3)"#,
            )
            .bind(&id)
            .bind(&run.auth.user_id)
            .bind(&run.auth.org_id)
            .fetch_one(connection)
            .await
        })
        .await;
    match exists {
        Ok(true) => return,
        Ok(false) => (),
        Err(error) => {
            tracing::warn!(%error, score_id = id, "stored judge skipped: cannot check score identity");
            return;
        }
    }
    let (output, usage) = match evaluate(
        gateway,
        model,
        &definition.id,
        definition.instructions.trim(),
        user,
        (min, max),
    )
    .await
    {
        Ok(result) => result,
        Err(reason) => {
            tracing::warn!(reason, score_id = id, "stored judge evaluation failed");
            return;
        }
    };
    let result = ScoreWrite {
        scorer_id: &definition.id,
        metadata: definition.score_metadata(),
        score: output.score,
        reason: output.reason.trim(),
        judge_usage: usage,
    };
    match database
        .run(async |connection| persist(connection, &id, run, result).await)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => {
            tracing::debug!(score_id = id, "stored judge score committed")
        }
        Ok(_) => tracing::debug!(score_id = id, "stored judge write did not insert a row"),
        Err(error) => tracing::warn!(%error, score_id = id, "stored judge score not confirmed"),
    }
}

fn score_id(run: &CompletedRun<'_>, scorer_id: &str) -> String {
    let mut hasher = Sha256::new();
    for field in [
        "stored-agent-judge-v1",
        &run.auth.org_id,
        &run.auth.user_id,
        run.agent_id,
        run.run_id,
        scorer_id,
    ] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    Builder::from_custom_bytes(bytes).into_uuid().to_string()
}

struct ScoreWrite<'a> {
    scorer_id: &'a str,
    metadata: Value,
    score: f64,
    reason: &'a str,
    judge_usage: Option<Value>,
}

async fn persist(
    connection: &mut PgConnection,
    id: &str,
    run: &CompletedRun<'_>,
    result: ScoreWrite<'_>,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    let (resource, thread) = run.thread_scope.unzip();
    let now = chrono::Utc::now();
    let evidence = json!({"score": result.score, "reason": result.reason});
    let mut metadata = serde_json::Map::new();
    if let Some(usage) = result.judge_usage {
        metadata.insert("judgeUsage".into(), usage);
    }
    if let Some(parent_span_id) = run.parent_span_id {
        metadata.insert("parentSpanId".into(), json!(parent_span_id));
    }
    let metadata = (!metadata.is_empty()).then_some(Value::Object(metadata));
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorers (id, "userId", "organizationId", "scorerId", "entityId", "entityType", "runId", scorer, score, reason, input, output, entity, source, "traceId", "resourceId", "threadId", "analyzeStepResult", metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1,$2,$3,$4,$5,'AGENT',$6,$7,$8,$9,$10,$11,$12,'LIVE',$13,$14,$15,$16,$17,$18,$18,$19,$19)
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(id)
    .bind(&run.auth.user_id)
    .bind(&run.auth.org_id)
    .bind(result.scorer_id)
    .bind(run.agent_id)
    .bind(run.run_id)
    .bind(result.metadata)
    .bind(result.score)
    .bind(result.reason)
    .bind(Json(run.input))
    .bind(Json(run.output))
    .bind(json!({"id": run.agent_id, "name": run.agent_name}))
    .bind(run.trace_id)
    .bind(resource)
    .bind(thread)
    .bind(evidence)
    .bind(metadata)
    .bind(now.naive_utc())
    .bind(now)
    .execute(connection)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured_judge(pairs: &[(&str, &str)]) -> StoredJudgeConfig {
        StoredJudgeConfig::from_launch(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn stored_judge_model_requires_supported_native_provider_identity() {
        let definition = |model| Definition {
            id: "judge".to_owned(),
            version_id: "judge-v1".to_owned(),
            name: "Judge".to_owned(),
            description: None,
            scorer_type: "llm-judge".to_owned(),
            model,
            instructions: "Judge the result".to_owned(),
            score_range: None,
            default_sampling: None,
        };
        assert_eq!(
            definition(json!({"provider":"openai","name":"fixture-judge"})).model(),
            Some("fixture-judge")
        );
        assert!(
            definition(json!({
                "provider":"scarlett",
                "name":"openai/fixture-judge"
            }))
            .model()
            .is_none()
        );
        assert!(
            definition(json!({
                "provider":"anthropic",
                "name":"fixture-judge"
            }))
            .model()
            .is_none()
        );
        assert!(
            definition(json!({
                "provider":"openai",
                "name":"anthropic/fixture-judge"
            }))
            .model()
            .is_none()
        );
    }

    #[test]
    fn native_runtime_requires_explicit_opt_in_and_complete_judge_settings() {
        let runtime = "SCARLETT_STORED_JUDGE_RUNTIME";
        let url = "SCARLETT_STORED_JUDGE_URL";
        let key = "SCARLETT_STORED_JUDGE_KEY";
        assert!(!configured_judge(&[]).enabled());
        assert!(
            !configured_judge(&[
                ("SCARLETT_STORED_JUDGE_RUNTIME", "on"),
                ("SCARLETT_GATEWAY_URL", "https://gateway.example"),
                ("SCARLETT_GATEWAY_API_KEY", "fixture")
            ])
            .enabled(),
            "Scarlett settings cannot enable native judge calls"
        );
        assert!(!configured_judge(&[(url, "http://127.0.0.1:1/v1"), (key, "fixture")]).enabled());
        let without_url = configured_judge(&[(runtime, "on"), (key, "fixture")]);
        let without_key = configured_judge(&[(runtime, "on"), (url, "http://127.0.0.1:1/v1")]);
        assert!(!without_url.enabled() && !without_key.enabled());
        assert!(
            configured_judge(&[
                (runtime, "on"),
                (url, "http://127.0.0.1:1/v1"),
                (key, "fixture")
            ])
            .enabled()
        );
        assert!(
            configured_judge(&[
                (runtime, "on"),
                (url, "http://127.0.0.1:1/v1  "),
                (key, "fixture")
            ])
            .enabled(),
            "surrounding endpoint whitespace is trimmed"
        );
        assert!(
            !configured_judge(&[
                (runtime, "on"),
                (url, "http://127.0.0.1:1/v1"),
                (key, " fixture ")
            ])
            .enabled(),
            "invalid key whitespace must disable native judging"
        );
    }

    #[test]
    fn gateway_endpoint_has_one_version_segment_and_rejects_unsafe_bases() {
        for base in [
            "https://gateway.example/prefix",
            "https://gateway.example/prefix/v1/",
        ] {
            assert_eq!(
                completion_endpoint(base).unwrap().as_str(),
                "https://gateway.example/prefix/v1/chat/completions"
            );
        }
        for base in [
            "http://example.com/v1",
            "https://x@host/v1",
            "https://host/v1?q=1",
            "https://host/#fragment",
            "https://host/v1/v1",
            "https://host/v1/chat/completions",
        ] {
            assert!(completion_endpoint(base).is_none(), "{base}");
        }
    }

    #[test]
    fn judge_prompt_enforces_its_own_encoded_byte_limit() {
        let input = |size| "a".repeat(size);
        let framing = "Input: \"\"\nOutput: []".len();
        assert_eq!(
            scoring_prompt(&input(MAX_PROMPT_BYTES - framing), &[] as &[Value])
                .unwrap()
                .len(),
            MAX_PROMPT_BYTES
        );
        assert!(scoring_prompt(&input(MAX_PROMPT_BYTES - framing + 1), &[] as &[Value]).is_err());
    }

    #[test]
    fn sampling_uses_a_stable_run_key_and_skips_unsupported_mechanisms() {
        let ratio = |rate| json!({"type":"ratio", "rate":rate});
        assert!(sampled(None, None, "abc"));
        assert!(!sampled(None, Some(&ratio(0.0)), "abc"));
        assert!(!sampled(None, Some(&ratio(0.5)), "abc"));
        assert!(sampled(None, Some(&ratio(0.75)), "abc"));
        assert!(sampled(Some(&ratio(1.0)), Some(&ratio(0.0)), "abc"));
        assert!(!sampled(Some(&ratio(0.0)), Some(&ratio(1.0)), "abc"));
        assert!(!sampled(Some(&ratio(2.0)), None, "abc"));
        assert!(!sampled(Some(&json!({"type":"unknown"})), None, "abc"));
        assert!(scorer_reference(&json!({"scorer":"canonical", "filter": {}})).is_none());
    }

    #[test]
    fn judge_cache_key_is_deterministic_bounded_and_sensitive_to_rubric() {
        let key_a = judge_cache_key("judge-1", "Score accuracy.", (0.0, 1.0));
        let key_b = judge_cache_key("judge-1", "Score accuracy.", (0.0, 1.0));
        let different_id = judge_cache_key("judge-2", "Score accuracy.", (0.0, 1.0));
        let different_rubric = judge_cache_key("judge-1", "Score clarity.", (0.0, 1.0));
        let different_range = judge_cache_key("judge-1", "Score accuracy.", (0.0, 10.0));

        assert_eq!(key_a, key_b);
        assert_ne!(key_a, different_id);
        assert_ne!(key_a, different_rubric);
        assert_ne!(key_a, different_range);
        assert!(key_a.starts_with("judge-"));
        assert!(key_a.len() <= 64);
        assert!(
            key_a
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        );
    }

    #[test]
    fn judge_request_uses_rig_core_schema_cache_key_and_retention() {
        let (body, cache_key) = build_judge_request(
            "gpt-5.4",
            "judge-1",
            "Judge the answer.",
            "Input: hi\nOutput: hello",
            (0.0, 1.0),
        )
        .unwrap();
        assert_eq!(body["model"], "gpt-5.4");
        assert_eq!(body["max_completion_tokens"], 768);
        assert!(body.get("max_tokens").is_none());
        assert_eq!(body["prompt_cache_key"], cache_key);
        assert_eq!(body["prompt_cache_retention"], "24h");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(
            body["messages"][0]["content"],
            "Judge the answer.\n\nReturn a score between 0 and 1, inclusive."
        );
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(body["messages"][1]["content"], "Input: hi\nOutput: hello");
        assert_eq!(
            body["response_format"],
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "judge",
                    "strict": true,
                    "schema": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["score", "reason"],
                        "properties": {
                            "score": {"type": "number"},
                            "reason": {"type": "string"}
                        }
                    }
                }
            })
        );

        let (chat_56, key_56) = build_judge_request(
            "gpt-5.6",
            "judge-1",
            "Judge the answer.",
            "Input: hi\nOutput: hello",
            (0.0, 1.0),
        )
        .unwrap();
        assert_eq!(chat_56["prompt_cache_key"], key_56);
        assert!(chat_56.get("prompt_cache_options").is_none());
        assert!(chat_56.get("prompt_cache_retention").is_none());

        let (fixture_body, fixture_key) = build_judge_request(
            "fixture-judge",
            "judge-1",
            "Judge the answer.",
            "Input: hi\nOutput: hello",
            (0.0, 1.0),
        )
        .unwrap();
        assert_eq!(fixture_body["max_tokens"], 768);
        assert_eq!(fixture_body["prompt_cache_key"], fixture_key);
        assert!(fixture_body.get("prompt_cache_options").is_none());
        assert!(fixture_body.get("prompt_cache_retention").is_none());
    }
}
