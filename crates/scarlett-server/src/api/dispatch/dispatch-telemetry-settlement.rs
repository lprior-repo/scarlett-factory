use chrono::{DateTime, Utc};
use rig_core::catalog::ModelFacts;
use rig_core::completion::Cost;
use scarlett_runtime::events::{RunCompletion, RunOutcome};
use scarlett_runtime::pg::factory_dispatch_leases::begin_claim_transaction;
use scarlett_runtime::pg::factory_open_runs::FactoryOpenRun;
use scarlett_runtime::providers::{CompletedUsage, PartialUsage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::num::NonZeroU64;
use std::time::Duration;
use tokio::sync::watch;

use super::TurnMeter;

const MAX_CALLS: usize = 16;
const LOCAL: &str = "local";
const INPUT: &str = "scarlett_model_total_input_tokens";
const OUTPUT: &str = "scarlett_model_total_output_tokens";
const CACHE_READ: &str = "scarlett_model_input_cache_read_tokens";
const REASONING: &str = "scarlett_model_output_reasoning_tokens";

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    calls: Vec<Call>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    interrupted_calls: Vec<InterruptedCall>,
    incomplete: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    audit_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audit_usage: Option<Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    started_at_ms: i64,
    ended_at_ms: i64,
    provider: Option<Provider>,
    model: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<NonZeroU64>,
    reasoning_tokens: Option<NonZeroU64>,
    price: Option<Price>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InterruptedCall {
    started_at_ms: i64,
    interrupted_at_ms: i64,
    provider: Option<Provider>,
    model: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<NonZeroU64>,
    reasoning_tokens: Option<NonZeroU64>,
    price: Option<Price>,
}

impl From<&PartialUsage> for InterruptedCall {
    fn from(completion: &PartialUsage) -> Self {
        let usage = &completion.usage;
        let provider = completion.provider.as_deref().and_then(Provider::parse);
        let model = provider.and_then(|provider| provider.model(completion.model.as_deref()?));
        let interrupted_at_ms = DateTime::<Utc>::from(completion.interrupted_at).timestamp_millis();
        Self {
            started_at_ms: DateTime::<Utc>::from(completion.started_at)
                .timestamp_millis()
                .min(interrupted_at_ms),
            interrupted_at_ms,
            provider,
            model,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cached_input_tokens.and_then(NonZeroU64::new),
            reasoning_tokens: usage.reasoning_tokens.and_then(NonZeroU64::new),
            price: usage.cost.map(Price::from),
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Openai,
    Anthropic,
    // Receipts staged before the rename. Rewriting them could exceed the table's size limit.
    #[serde(alias = "agent_api")]
    Scarlett,
}

impl Provider {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "openai" => Some(Self::Openai),
            "anthropic" => Some(Self::Anthropic),
            "scarlett" => Some(Self::Scarlett),
            _ => None,
        }
    }

    fn model(self, value: &str) -> Option<String> {
        ModelFacts::default()
            .for_model(self.name(), value)
            .map(|model| model.id.clone())
    }

    fn name(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::Scarlett => "scarlett",
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Price {
    Complete(f64),
    Partial(f64),
    Invalid,
}

impl From<Cost> for Price {
    fn from(cost: Cost) -> Self {
        if !cost.total.is_finite() || cost.total < 0.0 {
            Self::Invalid
        } else if cost.is_complete() {
            Self::Complete(cost.total)
        } else {
            Self::Partial(cost.total)
        }
    }
}

impl From<&CompletedUsage> for Call {
    fn from(completion: &CompletedUsage) -> Self {
        let usage = &completion.usage;
        let provider = completion.provider.as_deref().and_then(Provider::parse);
        let model = provider.and_then(|provider| provider.model(completion.model.as_deref()?));
        let ended_at_ms = DateTime::<Utc>::from(completion.ended_at).timestamp_millis();
        Self {
            started_at_ms: DateTime::<Utc>::from(completion.started_at)
                .timestamp_millis()
                .min(ended_at_ms),
            ended_at_ms,
            provider,
            model,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cached_input_tokens.and_then(NonZeroU64::new),
            reasoning_tokens: usage.reasoning_tokens.and_then(NonZeroU64::new),
            price: usage.cost.map(Price::from),
        }
    }
}

pub(super) fn capture(meter: &TurnMeter) -> Option<Evidence> {
    let calls = meter.completions();
    let interrupted_calls = meter.interrupted_completions();
    let overflow = meter.completion_overflow() || meter.interrupted_completion_overflow();
    if calls.is_empty() && interrupted_calls.is_empty() {
        return None;
    }
    let retained = calls.len().min(MAX_CALLS);
    Some(Evidence {
        calls: calls.iter().take(retained).map(Call::from).collect(),
        interrupted_calls: interrupted_calls
            .iter()
            .take(MAX_CALLS.saturating_sub(retained))
            .map(InterruptedCall::from)
            .collect(),
        incomplete: overflow
            || !interrupted_calls.is_empty()
            || calls.len() > MAX_CALLS
            || interrupted_calls.len() > MAX_CALLS,
        audit_only: !super::super::observability_store::enabled(),
        audit_usage: audit_usage(calls),
    })
}

impl Evidence {
    pub(super) async fn stage(
        &self,
        tx: &mut Tx<'_>,
        run: &FactoryOpenRun,
        attempt: i64,
        at_ms: i64,
    ) -> Result<(), sqlx::Error> {
        let matches: Option<i32> = sqlx::query_scalar(
            "INSERT INTO scarlett.kickoff_completion_telemetry AS t
                (run_id, org_id, factory_project_id, attempt, at_ms, evidence)
             VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (run_id) DO UPDATE SET evidence = t.evidence
             WHERE (t.org_id,t.factory_project_id,t.attempt,t.at_ms,t.evidence) =
                   (EXCLUDED.org_id,EXCLUDED.factory_project_id,EXCLUDED.attempt,EXCLUDED.at_ms,EXCLUDED.evidence)
             RETURNING 1",
        )
        .bind(&run.kickoff_id)
        .bind(&run.org_id)
        .bind(&run.factory_project_id)
        .bind(attempt)
        .bind(at_ms)
        .bind(sqlx::types::Json(self))
        .fetch_optional(&mut **tx)
        .await?;
        matches.map(|_| ()).ok_or_else(invalid_receipt)
    }
}

#[derive(sqlx::FromRow)]
struct Staged {
    run_id: String,
    org_id: String,
    factory_project_id: String,
    attempt: i64,
    at_ms: i64,
    evidence: sqlx::types::Json<Evidence>,
}

fn invalid_receipt() -> sqlx::Error {
    sqlx::Error::Protocol("Invalid kickoff telemetry receipt".to_owned())
}

pub(super) async fn settle(
    tx: &mut Tx<'_>,
    run: &FactoryOpenRun,
    attempt: i64,
    receipt: &RunCompletion,
    enabled: bool,
) -> Result<Value, sqlx::Error> {
    let staged = sqlx::query_as::<_, Staged>(
        "DELETE FROM scarlett.kickoff_completion_telemetry WHERE run_id = $1
         RETURNING run_id, org_id, factory_project_id, attempt, at_ms, evidence",
    )
    .bind(&run.kickoff_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(staged) = staged else {
        return Ok(json!({"status": "unreported"}));
    };
    let evidence = &staged.evidence.0;
    if staged.org_id != run.org_id
        || staged.factory_project_id != run.factory_project_id
        || staged.attempt != attempt
        || staged.at_ms != receipt.at_ms
        || (evidence.calls.is_empty() && evidence.interrupted_calls.is_empty())
        || evidence.calls.len() > MAX_CALLS
        || evidence.interrupted_calls.len() > MAX_CALLS
    {
        return Err(invalid_receipt());
    }
    let usage = evidence
        .audit_usage
        .clone()
        .unwrap_or_else(|| json!({"status": "unreported"}));
    if evidence.audit_only {
        return Ok(usage);
    }
    let user = if super::super::audit_read::is_human_actor_id(&run.started_by) {
        &run.started_by
    } else {
        &run.org_id
    };
    if !enabled {
        preserve(tx, &staged, run.started_at, receipt.end().outcome.code()).await?;
        return Ok(usage);
    }
    let ended = DateTime::<Utc>::from_timestamp_millis(staged.at_ms).ok_or_else(invalid_receipt)?;
    let trace = trace_id(
        &staged.org_id,
        &staged.factory_project_id,
        &staged.run_id,
        attempt,
    );
    let started = run
        .started_at
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    emit(
        tx,
        (&staged.org_id, user),
        &trace,
        project_uuid(&staged.factory_project_id)?,
        started,
        ended,
        receipt.end().outcome,
        evidence,
    )
    .await?;
    Ok(usage)
}

fn audit_usage(calls: &[CompletedUsage]) -> Option<Value> {
    let mut totals = serde_json::Map::new();
    let mut steps = Vec::new();
    let mut step_count = 0usize;
    let mut bytes = 2;
    for call in calls {
        let step = super::super::agent_controller::completion_token_usage(
            &call.usage,
        );
        let fields = step.as_object()?;
        if fields.is_empty() {
            continue;
        }
        for (field, count) in fields {
            let total = totals.entry(field).or_insert(json!(0));
            *total = json!(total.as_u64()?.checked_add(count.as_u64()?)?);
        }
        step_count += 1;
        if steps.len() + 1 == step_count {
            bytes += step.to_string().len() + 1;
            if bytes <= 2_400 {
                steps.push(step);
            }
        }
    }
    if step_count == 0 {
        return None;
    }
    let truncated = step_count - steps.len();
    let mut usage =
        json!({"status": "recorded", "stepCount": step_count, "totals": totals, "steps": steps});
    if truncated != 0 {
        usage["stepsTruncated"] = json!(truncated);
    }
    Some(usage)
}

async fn preserve(
    tx: &mut Tx<'_>,
    staged: &Staged,
    started_at_ms: Option<i64>,
    outcome: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO scarlett.kickoff_telemetry_drain
            (run_id, org_id, factory_project_id, attempt, started_at_ms, at_ms, evidence, outcome)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&staged.run_id)
    .bind(&staged.org_id)
    .bind(&staged.factory_project_id)
    .bind(staged.attempt)
    .bind(started_at_ms)
    .bind(staged.at_ms)
    .bind(&staged.evidence)
    .bind(outcome)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct DrainRow {
    run_id: String,
    org_id: String,
    factory_project_id: String,
    attempt: i64,
    at_ms: i64,
    evidence: Value,
    outcome: String,
    user_id: Option<String>,
    started_at_ms: Option<i64>,
}

pub(super) async fn run_drain(pool: PgPool, mut stop: watch::Receiver<bool>, enabled: bool) {
    if !enabled {
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            _ = tick.tick() => {}
        }
        let result = drain(&pool).await;
        if let Err(error) = result {
            tracing::warn!(%error, "Scarlett kickoff telemetry drain failed; retrying");
        }
    }
}

pub(super) async fn drain(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut tx = begin_claim_transaction(pool).await?;
    let rows = sqlx::query_as::<_, DrainRow>(
        "SELECT d.run_id, d.org_id, d.factory_project_id, d.attempt, d.started_at_ms, d.at_ms,
                d.evidence, d.outcome, r.started_by AS user_id
         FROM scarlett.kickoff_telemetry_drain d
         LEFT JOIN public.factory_open_runs r ON r.kickoff_id = d.run_id
           AND r.org_id = d.org_id AND r.factory_project_id = d.factory_project_id
         ORDER BY d.at_ms, d.run_id LIMIT 16 FOR UPDATE OF d SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }
    let mut drained = 0u64;
    let mut consumed: Vec<String> = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(outcome) = RunOutcome::from_reason(&row.outcome) else {
            tracing::warn!(run_id = %row.run_id, "Dropping staged kickoff telemetry with invalid outcome");
            consumed.push(row.run_id);
            continue;
        };
        let evidence = match serde_json::from_value::<Evidence>(row.evidence) {
            Ok(evidence)
                if (!evidence.calls.is_empty() || !evidence.interrupted_calls.is_empty())
                    && evidence.calls.len() <= MAX_CALLS
                    && evidence.interrupted_calls.len() <= MAX_CALLS =>
            {
                evidence
            }
            Ok(_) => {
                tracing::warn!(run_id = %row.run_id, "Dropping staged kickoff telemetry with invalid call count");
                consumed.push(row.run_id);
                continue;
            }
            Err(_) => {
                tracing::warn!(run_id = %row.run_id, "Dropping undecodable staged kickoff telemetry");
                consumed.push(row.run_id);
                continue;
            }
        };
        if !drainable(&evidence) {
            tracing::warn!(run_id = %row.run_id, "Dropping staged kickoff telemetry with invalid call timestamps");
            consumed.push(row.run_id);
            continue;
        }
        let Some(ended) = DateTime::<Utc>::from_timestamp_millis(row.at_ms) else {
            tracing::warn!(run_id = %row.run_id, "Dropping staged kickoff telemetry with invalid receipt timestamp");
            consumed.push(row.run_id);
            continue;
        };
        let started = row
            .started_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);
        let trace = trace_id(
            &row.org_id,
            &row.factory_project_id,
            &row.run_id,
            row.attempt,
        );
        let user = match row.user_id.as_deref() {
            Some(user) if super::super::audit_read::is_human_actor_id(user) => user,
            _ => &row.org_id,
        };
        emit(
            &mut tx,
            (&row.org_id, user),
            &trace,
            project_uuid(&row.factory_project_id)?,
            started,
            ended,
            outcome,
            &evidence,
        )
        .await?;
        consumed.push(row.run_id);
        drained += 1;
    }
    sqlx::query("DELETE FROM scarlett.kickoff_telemetry_drain WHERE run_id = ANY($1)")
        .bind(&consumed)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(drained)
}

fn drainable(evidence: &Evidence) -> bool {
    if evidence.calls.is_empty() && evidence.interrupted_calls.is_empty() {
        return false;
    }
    evidence.calls.iter().all(|call| {
        match (
            DateTime::<Utc>::from_timestamp_millis(call.started_at_ms),
            DateTime::<Utc>::from_timestamp_millis(call.ended_at_ms),
        ) {
            (Some(started), Some(ended)) => started <= ended,
            _ => false,
        }
    }) && evidence.interrupted_calls.iter().all(|call| {
        match (
            DateTime::<Utc>::from_timestamp_millis(call.started_at_ms),
            DateTime::<Utc>::from_timestamp_millis(call.interrupted_at_ms),
        ) {
            (Some(started), Some(interrupted)) => started <= interrupted,
            _ => false,
        }
    })
}

fn trace_id(org_id: &str, factory_project_id: &str, kickoff_id: &str, attempt: i64) -> String {
    let mut hash = Sha256::new();
    hash.update(b"scarlett.factory-kickoff-usage.v1\0");
    for part in [org_id, factory_project_id, kickoff_id] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(attempt.to_be_bytes());
    let mut id = format!("{:x}", hash.finalize());
    id.truncate(32);
    id
}

fn span_id(trace: &str, index: usize) -> String {
    let hash = Sha256::new()
        .chain_update(trace)
        .chain_update((index as u64).to_be_bytes())
        .finalize();
    let mut id = format!("{hash:x}");
    id.truncate(16);
    id
}

fn project_uuid(id: &str) -> Result<uuid::Uuid, sqlx::Error> {
    uuid::Uuid::parse_str(id).map_err(|_| invalid_receipt())
}

async fn emit(
    tx: &mut Tx<'_>,
    owner: (&str, &str),
    trace: &str,
    project: uuid::Uuid,
    started: Option<DateTime<Utc>>,
    ended: DateTime<Utc>,
    outcome: RunOutcome,
    evidence: &Evidence,
) -> Result<(), sqlx::Error> {
    let started = started
        .or_else(|| {
            evidence
                .calls
                .first()
                .map(|call| call.started_at_ms)
                .or_else(|| {
                    evidence
                        .interrupted_calls
                        .first()
                        .map(|call| call.started_at_ms)
                })
                .and_then(DateTime::<Utc>::from_timestamp_millis)
        })
        .ok_or_else(invalid_receipt)?
        .min(ended);
    let root = span_id(trace, 0);
    Span {
        id: &root,
        parent: None,
        kind: "agent_run",
        name: "Factory kickoff",
        started,
        ended,
        outcome: outcome.code(),
        error: (outcome == RunOutcome::Error).then(|| json!({"code":"provider_turn_failed"})),
        provider: None,
        model: None,
        attributes: evidence.incomplete.then(|| json!({"usageIncomplete":true})),
    }
    .insert(tx, owner, trace, project)
    .await?;
    let complete_offset = evidence.calls.len();
    for (index, call) in evidence.interrupted_calls.iter().enumerate() {
        let id = span_id(trace, complete_offset + index + 1);
        let started = DateTime::<Utc>::from_timestamp_millis(call.started_at_ms)
            .ok_or_else(invalid_receipt)?;
        let interrupted = DateTime::<Utc>::from_timestamp_millis(call.interrupted_at_ms)
            .ok_or_else(invalid_receipt)?;
        if started > interrupted {
            return Err(invalid_receipt());
        }
        Span {
            id: &id,
            parent: Some(&root),
            kind: "model_generation",
            name: "Model generation",
            started,
            ended: interrupted,
            outcome: "interrupted",
            error: Some(json!({"code":"provider_turn_interrupted"})),
            provider: call.provider,
            model: call.model.as_deref(),
            attributes: Some(json!({"usageIncomplete":true})),
        }
        .insert(tx, owner, trace, project)
        .await?;
        call.emit_metrics(tx, owner, trace, project, &id, interrupted)
            .await?;
    }
    for (index, call) in evidence.calls.iter().enumerate() {
        let id = span_id(trace, index + 1);
        let started = DateTime::<Utc>::from_timestamp_millis(call.started_at_ms)
            .ok_or_else(invalid_receipt)?;
        let ended =
            DateTime::<Utc>::from_timestamp_millis(call.ended_at_ms).ok_or_else(invalid_receipt)?;
        if started > ended {
            return Err(invalid_receipt());
        }
        Span {
            id: &id,
            parent: Some(&root),
            kind: "model_generation",
            name: "Model generation",
            started,
            ended,
            outcome: "complete",
            error: None,
            provider: call.provider,
            model: call.model.as_deref(),
            attributes: None,
        }
        .insert(tx, owner, trace, project)
        .await?;
        call.emit_metrics(tx, owner, trace, project, &id, ended, evidence.incomplete)
            .await?;
    }
    Ok(())
}

struct Span<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    kind: &'static str,
    name: &'static str,
    started: DateTime<Utc>,
    ended: DateTime<Utc>,
    outcome: &'static str,
    error: Option<Value>,
    provider: Option<Provider>,
    model: Option<&'a str>,
    attributes: Option<Value>,
}

impl Span<'_> {
    async fn insert(
        self,
        tx: &mut Tx<'_>,
        (org, user): (&str, &str),
        trace: &str,
        project: uuid::Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(r#"INSERT INTO public.scarlett_ai_spans
            ("traceId","spanId","parentSpanId",name,"spanType","isEvent",
             "startedAt","endedAt","createdAt","startedAtZ","endedAtZ","createdAtZ",
             "organizationId","userId","serviceName",environment,provider,model,outcome,error,attributes,project_id)
             VALUES ($1,$2,$3,$4,$5,false,$6,$7,$7,$8,$9,$9,$16,$17,'scarlett','local',$10,$11,$12,$13,$14,$15)"#)
            .bind(trace).bind(self.id).bind(self.parent).bind(self.name).bind(self.kind)
            .bind(self.started.naive_utc()).bind(self.ended.naive_utc())
            .bind(self.started).bind(self.ended)
            .bind(self.provider.map(Provider::name)).bind(self.model)
            .bind(self.outcome).bind(self.error).bind(self.attributes).bind(project).bind(org).bind(user)
            .execute(&mut **tx).await?;
        Ok(())
    }
}

impl InterruptedCall {
    fn metrics(&self) -> impl Iterator<Item = (&'static str, u64, Option<Price>)> {
        let carrier = if self.input_tokens.is_some() {
            INPUT
        } else {
            OUTPUT
        };
        [
            (INPUT, self.input_tokens),
            (OUTPUT, self.output_tokens),
            (CACHE_READ, self.cache_read_tokens.map(NonZeroU64::get)),
            (REASONING, self.reasoning_tokens.map(NonZeroU64::get)),
        ]
        .into_iter()
        .filter_map(move |(name, value)| {
            Some((
                name,
                value?,
                if name == carrier { self.price } else { None },
            ))
        })
    }

    async fn emit_metrics(
        &self,
        tx: &mut Tx<'_>,
        (org, user): (&str, &str),
        trace: &str,
        project: uuid::Uuid,
        span: &str,
        ended: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let usage_id = format!("{trace}:{span}");
        for (name, value, price) in self.metrics() {
            let id = format!("{usage_id}:{name}");
            let mut payload = json!({
                "metricId": id, "usageId": usage_id, "traceId": trace, "spanId": span,
                "name": name, "value": value, "timestamp": ended.to_rfc3339(),
                "organizationId": org, "userId": user, "environment": LOCAL,
                "serviceName": "scarlett",
            });
            if let Some(provider) = self.provider {
                payload["provider"] = json!(provider.name());
            }
            if let Some(model) = &self.model {
                payload["model"] = json!(model);
            }
            payload["labels"] = json!({"usageIncomplete":"true"});
            if let Some(price) = price {
                price.allocate(&mut payload);
            }
            sqlx::query("INSERT INTO public.scarlett_observability_events (kind,id,payload,timestamp,project_id) VALUES ('metric',$1,$2,$3,$4)")
                .bind(id).bind(payload).bind(ended).bind(project).execute(&mut **tx).await?;
        }
        Ok(())
    }
}

impl Call {
    fn metrics(&self) -> impl Iterator<Item = (&'static str, u64, Option<Price>)> {
        let carrier = if self.input_tokens.is_some() {
            INPUT
        } else {
            OUTPUT
        };
        [
            (INPUT, self.input_tokens),
            (OUTPUT, self.output_tokens),
            (CACHE_READ, self.cache_read_tokens.map(NonZeroU64::get)),
            (REASONING, self.reasoning_tokens.map(NonZeroU64::get)),
        ]
        .into_iter()
        .filter_map(move |(name, value)| {
            Some((
                name,
                value?,
                if name == carrier { self.price } else { None },
            ))
        })
    }

    async fn emit_metrics(
        &self,
        tx: &mut Tx<'_>,
        (org, user): (&str, &str),
        trace: &str,
        project: uuid::Uuid,
        span: &str,
        ended: DateTime<Utc>,
        incomplete: bool,
    ) -> Result<(), sqlx::Error> {
        let usage_id = format!("{trace}:{span}");
        for (name, value, price) in self.metrics() {
            let id = format!("{usage_id}:{name}");
            let mut payload = json!({
                "metricId": id, "usageId": usage_id, "traceId": trace, "spanId": span,
                "name": name, "value": value, "timestamp": ended.to_rfc3339(),
                "organizationId": org, "userId": user, "environment": LOCAL,
                "serviceName": "scarlett",
            });
            if let Some(provider) = self.provider {
                payload["provider"] = json!(provider.name());
            }
            if let Some(model) = &self.model {
                payload["model"] = json!(model);
            }
            if incomplete {
                payload["labels"] = json!({"usageIncomplete":"true"});
            }
            if let Some(price) = price {
                price.allocate(&mut payload);
            }
            sqlx::query("INSERT INTO public.scarlett_observability_events (kind,id,payload,timestamp,project_id) VALUES ('metric',$1,$2,$3,$4)")
                .bind(id).bind(payload).bind(ended).bind(project).execute(&mut **tx).await?;
        }
        Ok(())
    }
}

impl Price {
    fn allocate(self, event: &mut Value) {
        let (amount, error) = match self {
            Self::Complete(amount) => (Some(amount), None),
            Self::Partial(amount) => (Some(amount), Some("partial_cost")),
            Self::Invalid => (None, Some("invalid_cost")),
        };
        if let Some(amount) = amount {
            event["estimatedCost"] = json!(amount);
            event["costUnit"] = json!("USD");
        }
        event["costMetadata"] = json!({"allocation":"query_total"});
        if let Some(error) = error {
            event["costMetadata"]["error"] = json!(error);
        }
    }
}

#[cfg(test)]
#[path = "dispatch-telemetry-settlement-tests.rs"]
mod tests;
