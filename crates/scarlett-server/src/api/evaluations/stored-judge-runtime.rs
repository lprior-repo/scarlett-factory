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

use super::request_auth::RequestAuth;
use super::agent_generate::{scoring::ScoringInput, valid_model_id};
use super::contract::agent_api::stored_scope::StoredScope;

#[path = "stored-judge-experiment.rs"]
mod experiment;
pub(super) use experiment::{
    ExperimentJudges, ExperimentJudgment, ExperimentScore, judge_experiment,
    published_experiment_pins, resolve_experiment_judges, run_scorer_target,
};

#[path = "stored-judge-trace.rs"]
mod trace;
use trace::{TraceScoreWrite, TraceSpan, persist_trace_score};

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
    organization_id: String,
    project_id: String,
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
    gateway: Option<Arc<Gateway>>,
}

pub(super) struct TraceScoreTarget {
    pub job_id: String,
    pub trace_id: String,
    pub span_id: Option<String>,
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
            "id": self.id, "name": name, "type": "agent", "hasJudge": self.scorer_type == "llm-judge",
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
    project: &str,
    reference: &str,
    selection: VersionSelection<'_>,
) -> Result<Option<Definition>, sqlx::Error> {
    let (pins, exact_version) = match selection {
        VersionSelection::ActiveOrPinned(pins) => (pins, None),
        VersionSelection::Exact(version) => (None, Some(version)),
    };
    if builtin::registered(reference) {
        let pin = exact_version.or_else(|| pins.and_then(|p| p.get(reference)).and_then(Value::as_str));
        return Ok(builtin::definition(org, project, reference, pin));
    }
    let mut matches = sqlx::query_as::<_, Definition>(
        r#"SELECT d."organizationId" AS organization_id, d."projectId" AS project_id, d.id, v.id AS version_id, v.name, v.description, v.type AS scorer_type, v.model, v.instructions, v."scoreRange" AS score_range,
                  v."defaultSampling" AS default_sampling
           FROM public.scarlett_scorer_definitions d
           JOIN public.scarlett_scorer_definition_versions v
             ON v.id = COALESCE($4::text, $3::jsonb->>d.id, $3::jsonb->>$2::text, d."activeVersionId")
             AND v."scorerDefinitionId" = d.id
           WHERE d."organizationId" = $1 AND d."projectId" = $5 AND d.status = 'published'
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
    Ok(first.filter(|first| {
        tenancy_matches(org, project, &first.organization_id, &first.project_id)
            && (first.id == reference || matches.next().is_none())
    }))
}

fn tenancy_matches(
    org: &str,
    project: &str,
    definition_org: &str,
    definition_project: &str,
) -> bool {
    definition_org == org && definition_project == project
}

pub(super) async fn resolve_trace_scorer(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    scope: &StoredScope,
    reference: &str,
) -> Result<TraceScorer, TraceScorerError> {
    let deadline = Instant::now() + TOTAL_BUDGET;
    let database = Database { pool, deadline };
    if let Some(definition) = builtin::definition(scope.org_id(), scope.project_key(), reference, None) {
        if !builtin::local(reference) && !config.enabled() { return Err(TraceScorerError::Unavailable); }
        return Ok(TraceScorer { definition, gateway: config.0.clone() });
    }
    let resolved = timeout_at(
        deadline,
        database.run(async |connection| {
            sqlx::query_as::<_, Definition>(
                r#"SELECT d."organizationId" AS organization_id, d."projectId" AS project_id, d.id, v.id AS version_id, v.name, v.description, v.type AS scorer_type,
                      v.model, v.instructions, v."scoreRange" AS score_range,
                      v."defaultSampling" AS default_sampling
               FROM public.scarlett_scorer_definitions d
               JOIN public.scarlett_scorer_definition_versions v
                 ON v.id = d."activeVersionId" AND v."scorerDefinitionId" = d.id
               WHERE d."organizationId" = $1 AND d."projectId" = $3 AND d.status = 'published'
                 AND d.id = $2
                 AND octet_length(d.id) <= 256 AND octet_length(v.name) <= 256
                 AND coalesce(octet_length(v.description), 0) <= 4096
                 AND coalesce(octet_length(v.instructions), 0) <= 8192
                 AND coalesce(octet_length(v.model::text), 0) <= 2048
                 AND coalesce(octet_length(v."scoreRange"::text), 0) <= 1024
               LIMIT 1"#,
            )
            .bind(&scope.org_id())
            .bind(reference)
            .bind(&scope.project_key())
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
    definition.model().ok_or(TraceScorerError::Unsupported)?;
    definition.range().ok_or(TraceScorerError::Unsupported)?;
    if definition.instructions.trim().is_empty() {
        return Err(TraceScorerError::Unsupported);
    }
    Ok(TraceScorer { definition, gateway: config.0.clone() })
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

pub(super) fn trace_scorer_id(scorer: &TraceScorer) -> &str {
    &scorer.definition.id
}

pub(super) async fn score_candidates(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    scope: &StoredScope,
    reference: &str,
    query: &Value,
    candidates: &[Value],
) -> Result<Vec<f64>, &'static str> {
    let deadline = Instant::now() + TOTAL_BUDGET;
    timeout_at(deadline, async {
        let _permit = ADMISSION.try_acquire().map_err(|_| "Scorer is busy")?;
        let scorer = resolve_trace_scorer(pool, config, scope, reference).await
            .map_err(|_| "Scorer unavailable in this project")?;
        use futures_util::{StreamExt, TryStreamExt, stream};
        let mut candidates = candidates.iter();
        let scores = std::iter::from_fn(|| {
            let candidate = candidates.next()?;
            Some(score_candidate(&scorer, scope, query, candidate))
        });
        stream::iter(scores).buffered(3).try_collect().await
    }).await.map_err(|_| "Scoring deadline expired")?
}

async fn score_candidate(
    scorer: &TraceScorer,
    scope: &StoredScope,
    query: &Value,
    candidate: &Value,
) -> Result<f64, &'static str> {
    let definition = &scorer.definition;
    if builtin::registered(&definition.id) {
        return builtin::score(definition, scorer.gateway.as_deref(), query, candidate, &Value::Null)
            .await.map(|(output, _)| output.score);
    }
    let prompt = scoring_prompt(query, candidate).map_err(|_| "Scoring input too large")?;
    evaluate(scorer.gateway.as_deref().ok_or("Scorer unavailable")?,
        definition.model().ok_or("Invalid scorer model")?, &definition.id,
        definition.instructions.trim(), &prompt, scope.org_id(), scope.project_key(),
        definition.range().ok_or("Invalid scorer range")?).await.map(|(output, _)| output.score)
}

pub(super) async fn execute_trace_scoring(
    pool: PgPool,
    scorer: TraceScorer,
    auth: RequestAuth,
    project_id: String,
    targets: Vec<TraceScoreTarget>,
    _permit: tokio::sync::SemaphorePermit<'static>,
    owner_id: String,
) {
    let deadline = Instant::now() + TOTAL_BUDGET;
    let run = score_trace_targets(&pool, &scorer, &auth, &project_id, targets, deadline, &owner_id);
    if timeout_at(deadline, run).await.is_err() {
        tracing::warn!("trace scoring budget expired; an in-flight score may have committed");
    }
}

async fn score_trace_targets(
    pool: &PgPool,
    scorer: &TraceScorer,
    auth: &RequestAuth,
    project_id: &str,
    targets: Vec<TraceScoreTarget>,
    deadline: Instant,
    owner_id: &str,
) {
    use futures_util::{StreamExt, stream};
    let mut results = stream::iter(targets)
        .map(|target| score_one_trace(pool, scorer, auth, project_id, target, deadline, owner_id))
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
    project_id: &str,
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
    let outcome = score_one_trace_inner(pool, scorer, auth, project_id, &target, deadline).await;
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
    project_id: &str,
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
                      COALESCE(s.input, 'null'::jsonb) AS input,
                      COALESCE(s.output, 'null'::jsonb) AS output
               FROM public.scarlett_ai_spans s
               WHERE s."traceId" = $1
                 AND COALESCE(s."organizationId", 'local') = $3
                 AND s.project_id = $4::uuid
                 AND (($2::text IS NOT NULL AND s."spanId" = $2)
                      OR ($2::text IS NULL AND s."parentSpanId" IS NULL))
               ORDER BY s."startedAt", s."spanId"
               LIMIT 1"#,
            )
            .bind(&target.trace_id)
            .bind(target.span_id.as_deref())
            .bind(&auth.org_id)
            .bind(project_id)
            .fetch_optional(connection)
            .await
        })
        .await
        .map_err(|_| "Trace lookup failed")?
        .ok_or("Trace or target span not found")?;
    let definition = &scorer.definition;
    let gateway = scorer.gateway.as_deref();
    let (judged, usage) = timeout_at(deadline, async {
        if builtin::registered(&definition.id) {
            return builtin::score(definition, gateway, &span.input, &span.output, &span.input["groundTruth"]).await;
        }
        let prompt = scoring_prompt(&span.input, &span.output)
            .map_err(|_| "Scoring prompt exceeds runtime limits")?;
        evaluate(gateway.ok_or("judge unavailable")?, definition.model().ok_or("invalid model")?,
            &definition.id, definition.instructions.trim(), &prompt, &auth.org_id,
            project_id, definition.range().ok_or("invalid range")?).await
    }).await.map_err(|_| "Trace scoring deadline expired")??;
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
                    project_id,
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

pub(super) struct CompletedRun<'a> {
    pub auth: &'a RequestAuth,
    pub project_id: &'a str,
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub run_id: &'a str,
    pub thread_scope: Option<(&'a str, &'a str)>,
    pub trace_id: Option<&'a str>,
    pub parent_span_id: Option<&'a str>,
    pub input: &'a ScoringInput<'a>,
    pub output: &'a [Value],
}

#[path = "builtin-scorers.rs"]
pub(super) mod builtin;
#[path = "live-scoring.rs"]
mod live;
pub(super) use live::score_generate_output;
#[cfg(test)]
pub(in crate::units) use live::LIVE_BUDGET;

fn scorer_reference(entry: &Value) -> Option<&str> {
    if entry.get("filter").is_some_and(|v| !v.is_null() && !v.as_object().is_some_and(|o| !o.is_empty())) {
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

fn judge_cache_key(
    judge_id: &str,
    instructions: &str,
    org_id: &str,
    project_id: &str,
    (min, max): (f64, f64),
) -> String {
    let mut hasher = Sha256::new();
    let min_bits = min.to_bits().to_string();
    let max_bits = max.to_bits().to_string();
    for field in [
        "stored-judge-cache-v3",
        judge_id,
        instructions,
        org_id,
        project_id,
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
    org_id: &str,
    project_id: &str,
    (min, max): (f64, f64),
) -> Result<(Value, String), &'static str> {
    let cache_key = judge_cache_key(judge_id, instructions, org_id, project_id, (min, max));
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
    org_id: &str,
    project_id: &str,
    range: (f64, f64),
) -> Result<(JudgeOutput, Option<Value>), &'static str> {
    let (min, max) = range;
    let (body, cache_key) = build_judge_request(
        model,
        judge_id,
        instructions,
        user,
        org_id,
        project_id,
        range,
    )?;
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
    let output = parse_judgment(content, (min, max))?;
    let usage = reply
        .get_mut("usage")
        .filter(|usage| usage.is_object())
        .map(Value::take);
    Ok((output, usage))
}

fn parse_judgment(content: &str, (min, max): (f64, f64)) -> Result<JudgeOutput, &'static str> {
    let output: JudgeOutput = serde_json::from_str(content).map_err(|_| "invalid judge output")?;
    if !(min..=max).contains(&output.score)
        || output.reason.trim().is_empty()
        || output.reason.contains('\0')
    {
        return Err("invalid judge score or reason");
    }
    Ok(output)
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



fn score_id(
    auth: &RequestAuth,
    project_id: &str,
    agent_id: &str,
    run_id: &str,
    scorer_id: &str,
) -> String {
    let mut hasher = Sha256::new();
    for field in [
        "stored-agent-judge-v2",
        &auth.org_id,
        &auth.user_id,
        project_id,
        agent_id,
        run_id,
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



#[cfg(test)]
#[path = "stored-judge-runtime-tests.rs"]
mod tests;
#[cfg(test)]
#[path = "gateway-routing-tests.rs"]
mod gateway_routing_tests;
