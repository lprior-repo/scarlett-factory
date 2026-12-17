use chrono::{DateTime, Utc};
use factory_rig::{CompletedUsage, UsagePrice};
use mastra_pg::factory_open_runs::FactoryOpenRun;
use rig_core::catalog::ModelFacts;
use scarlett_events_rs::{RunCompletion, RunOutcome};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::num::NonZeroU64;

use super::TurnMeter;

const MAX_CALLS: usize = 12;
const LOCAL: &str = "local";
const INPUT: &str = "mastra_model_total_input_tokens";
const OUTPUT: &str = "mastra_model_total_output_tokens";
const CACHE_READ: &str = "mastra_model_input_cache_read_tokens";
const REASONING: &str = "mastra_model_output_reasoning_tokens";

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    calls: Vec<Call>,
    incomplete: bool,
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

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Openai,
    Anthropic,
    Mastra,
}

impl Provider {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "openai" => Some(Self::Openai),
            "anthropic" => Some(Self::Anthropic),
            "mastra" => Some(Self::Mastra),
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
            Self::Mastra => "mastra",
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

impl From<UsagePrice> for Price {
    fn from(value: UsagePrice) -> Self {
        match value {
            UsagePrice::CompleteUsd(amount) if amount.is_finite() && amount >= 0.0 => Self::Complete(amount),
            UsagePrice::PartialUsd(amount) if amount.is_finite() && amount >= 0.0 => Self::Partial(amount),
            _ => Self::Invalid,
        }
    }
}

impl From<&CompletedUsage> for Call {
    fn from(usage: &CompletedUsage) -> Self {
        let provider = usage.provider.as_deref().and_then(Provider::parse);
        let model = provider.and_then(|provider| provider.model(usage.model.as_deref()?));
        let ended_at_ms = DateTime::<Utc>::from(usage.ended_at).timestamp_millis();
        Self {
            started_at_ms: DateTime::<Utc>::from(usage.started_at).timestamp_millis().min(ended_at_ms),
            ended_at_ms,
            provider,
            model,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            price: usage.price.map(Price::from),
        }
    }
}

pub(super) fn capture(meter: &TurnMeter) -> Option<Evidence> {
    let calls = meter.completions();
    (!calls.is_empty() && super::super::observability_store::enabled()).then(|| Evidence {
        calls: calls.iter().take(MAX_CALLS).map(Call::from).collect(),
        incomplete: meter.completion_overflow() || calls.len() > MAX_CALLS,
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
) -> Result<(), sqlx::Error> {
    let staged = sqlx::query_as::<_, Staged>(
        "DELETE FROM scarlett.kickoff_completion_telemetry WHERE run_id = $1
         RETURNING run_id, org_id, factory_project_id, attempt, at_ms, evidence",
    )
    .bind(&run.kickoff_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(staged) = staged else { return Ok(()) };
    let evidence = &staged.evidence.0;
    if staged.org_id != run.org_id
        || staged.factory_project_id != run.factory_project_id
        || staged.attempt != attempt
        || staged.at_ms != receipt.at_ms
        || evidence.calls.is_empty()
        || evidence.calls.len() > MAX_CALLS
    {
        return Err(invalid_receipt());
    }
    if run.org_id != LOCAL {
        return Ok(());
    }
    if !enabled {
        return preserve(tx, &staged, &evidence, receipt.end().outcome.code()).await;
    }
    let ended = DateTime::<Utc>::from_timestamp_millis(staged.at_ms).ok_or_else(invalid_receipt)?;
    let trace = trace_id(&staged.org_id, &staged.factory_project_id, &staged.run_id, attempt);
    let started = run.started_at.and_then(DateTime::<Utc>::from_timestamp_millis);
    emit(tx, &trace, started, ended, receipt.end().outcome, evidence).await
}

// A flag-off worker must not silently discard evidence staged by an enabled one:
// park it in the drain table, which survives independently of kickoff acknowledgement.
async fn preserve(
    tx: &mut Tx<'_>,
    staged: &Staged,
    evidence: &Evidence,
    outcome: &str,
) -> Result<(), sqlx::Error> {
    let preserved: Option<i32> = sqlx::query_scalar(
        "INSERT INTO scarlett.kickoff_telemetry_drain AS d
            (run_id, org_id, factory_project_id, attempt, at_ms, evidence, outcome)
         VALUES ($1,$2,$3,$4,$5,$6,$7)
         ON CONFLICT (run_id) DO UPDATE SET evidence = d.evidence, outcome = d.outcome
         WHERE (d.org_id,d.factory_project_id,d.attempt,d.at_ms,d.evidence,d.outcome) =
               (EXCLUDED.org_id,EXCLUDED.factory_project_id,EXCLUDED.attempt,EXCLUDED.at_ms,EXCLUDED.evidence,EXCLUDED.outcome)
         RETURNING 1",
    )
    .bind(&staged.run_id)
    .bind(&staged.org_id)
    .bind(&staged.factory_project_id)
    .bind(staged.attempt)
    .bind(staged.at_ms)
    .bind(sqlx::types::Json(evidence))
    .bind(outcome)
    .fetch_optional(&mut **tx)
    .await?;
    preserved.map(|_| ()).ok_or_else(invalid_receipt)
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
}

// Emits preserved evidence whenever observability is enabled. A failed emission keeps
// every row staged for the next tick; undecodable or structurally invalid rows are
// dropped with a warning so the drain cannot churn on evidence it can never emit.
pub(super) async fn drain(pool: &PgPool, enabled: bool) -> Result<u64, sqlx::Error> {
    if !enabled {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let rows = sqlx::query_as::<_, DrainRow>(
        "SELECT run_id, org_id, factory_project_id, attempt, at_ms, evidence, outcome
         FROM scarlett.kickoff_telemetry_drain
         WHERE org_id = $1 ORDER BY at_ms LIMIT 16 FOR UPDATE",
    )
    .bind(LOCAL)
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
            tracing::warn!(run_id = %row.run_id, outcome = %row.outcome, "Dropping staged kickoff telemetry with invalid outcome");
            consumed.push(row.run_id);
            continue;
        };
        let evidence = match serde_json::from_value::<Evidence>(row.evidence) {
            Ok(evidence) if !evidence.calls.is_empty() && evidence.calls.len() <= MAX_CALLS => evidence,
            Ok(_) => {
                tracing::warn!(run_id = %row.run_id, "Dropping staged kickoff telemetry with invalid call count");
                consumed.push(row.run_id);
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, run_id = %row.run_id, "Dropping undecodable staged kickoff telemetry");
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
        let started = evidence
            .calls
            .first()
            .and_then(|call| DateTime::<Utc>::from_timestamp_millis(call.started_at_ms));
        let trace = trace_id(&row.org_id, &row.factory_project_id, &row.run_id, row.attempt);
        emit(&mut tx, &trace, started, ended, outcome, &evidence).await?;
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
    let Some(first) = evidence.calls.first() else {
        return false;
    };
    DateTime::<Utc>::from_timestamp_millis(first.started_at_ms).is_some()
        && evidence.calls.iter().all(|call| {
            match (
                DateTime::<Utc>::from_timestamp_millis(call.started_at_ms),
                DateTime::<Utc>::from_timestamp_millis(call.ended_at_ms),
            ) {
                (Some(started), Some(ended)) => started <= ended,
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

async fn emit(
    tx: &mut Tx<'_>,
    trace: &str,
    started: Option<DateTime<Utc>>,
    ended: DateTime<Utc>,
    outcome: RunOutcome,
    evidence: &Evidence,
) -> Result<(), sqlx::Error> {
    let started = started.or_else(|| {
        DateTime::<Utc>::from_timestamp_millis(evidence.calls.first()?.started_at_ms)
    }).ok_or_else(invalid_receipt)?.min(ended);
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
    }.insert(tx, trace).await?;
    for (index, call) in evidence.calls.iter().enumerate() {
        let id = span_id(trace, index + 1);
        let started = DateTime::<Utc>::from_timestamp_millis(call.started_at_ms).ok_or_else(invalid_receipt)?;
        let ended = DateTime::<Utc>::from_timestamp_millis(call.ended_at_ms).ok_or_else(invalid_receipt)?;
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
        }.insert(tx, trace).await?;
        call.emit_metrics(tx, trace, &id, ended, evidence.incomplete).await?;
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
    async fn insert(self, tx: &mut Tx<'_>, trace: &str) -> Result<(), sqlx::Error> {
        sqlx::query(r#"INSERT INTO public.mastra_ai_spans
            ("traceId","spanId","parentSpanId",name,"spanType","isEvent",
             "startedAt","endedAt","createdAt","startedAtZ","endedAtZ","createdAtZ",
             "organizationId","userId","serviceName",environment,provider,model,outcome,error,attributes)
             VALUES ($1,$2,$3,$4,$5,false,$6,$7,$7,$8,$9,$9,'local','local','scarlett','local',$10,$11,$12,$13,$14)
             ON CONFLICT ("traceId","spanId") DO NOTHING"#)
            .bind(trace).bind(self.id).bind(self.parent).bind(self.name).bind(self.kind)
            .bind(self.started.naive_utc()).bind(self.ended.naive_utc())
            .bind(self.started).bind(self.ended)
            .bind(self.provider.map(Provider::name)).bind(self.model)
            .bind(self.outcome).bind(self.error).bind(self.attributes)
            .execute(&mut **tx).await?;
        Ok(())
    }
}

impl Call {
    fn metrics(&self) -> impl Iterator<Item = (&'static str, u64, Option<Price>)> {
        let carrier = if self.input_tokens.is_some() { INPUT } else { OUTPUT };
        [
            (INPUT, self.input_tokens),
            (OUTPUT, self.output_tokens),
            (CACHE_READ, self.cache_read_tokens.map(NonZeroU64::get)),
            (REASONING, self.reasoning_tokens.map(NonZeroU64::get)),
        ].into_iter().filter_map(move |(name, value)| {
            Some((name, value?, if name == carrier { self.price } else { None }))
        })
    }

    async fn emit_metrics(
        &self, tx: &mut Tx<'_>, trace: &str, span: &str, ended: DateTime<Utc>, incomplete: bool,
    ) -> Result<(), sqlx::Error> {
        let usage_id = format!("{trace}:{span}");
        for (name, value, price) in self.metrics() {
            let id = format!("{usage_id}:{name}");
            let mut payload = json!({
                "metricId": id, "usageId": usage_id, "traceId": trace, "spanId": span,
                "name": name, "value": value, "timestamp": ended.to_rfc3339(),
                "organizationId": LOCAL, "userId": LOCAL, "environment": LOCAL,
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
            sqlx::query("INSERT INTO public.scarlett_observability_events (kind,id,payload,timestamp) VALUES ('metric',$1,$2,$3)
                ON CONFLICT (kind,id) DO NOTHING")
                .bind(id).bind(payload).bind(ended).execute(&mut **tx).await?;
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
#[path = "factory-dispatch-telemetry-settlement-tests.rs"]
mod tests;
