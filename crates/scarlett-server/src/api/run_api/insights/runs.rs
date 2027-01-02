use std::collections::BTreeMap;

use scarlett_runtime::api_runs::uuid_to_ulid;
use scarlett_runtime::flow::steps::Job;
use serde_json::{Value, json};
use sqlx::Row;
use sqlx::postgres::{PgPool, PgRow};
use uuid::Uuid;

use super::{BoxFuture, RunApiError, RunRecords, Scope, UsageWindow, timestamp};

pub(super) const MAX_RUNS: usize = 10_000;
const MAX_RECEIPTS: usize = 100_000;

pub struct StoredRuns(pub PgPool);

#[derive(sqlx::FromRow)]
struct AggregateRow {
    runs: i64,
    wall_ms: i64,
}

#[derive(sqlx::FromRow)]
struct RunRow {
    wall_ms: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct ReceiptRow {
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    has_receipt: bool,
    body: Vec<u8>,
    step_state: String,
    step_ms: Option<i64>,
    step_started_ms: Option<i64>,
    provider: Option<String>,
    model: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    long_cache_write_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    started_ms: Option<i64>,
    duration_ms: Option<i64>,
    cost_microusd: Option<i64>,
}

#[derive(Clone, Copy, Default)]
struct Sum {
    value: Option<i64>,
    observed: bool,
}

impl Sum {
    fn add(&mut self, value: Option<i64>) {
        self.add_sum(Self {
            value,
            observed: true,
        });
    }

    fn add_sum(&mut self, other: Self) {
        if !other.observed {
            return;
        }
        self.value = if !self.observed {
            other.value
        } else {
            match (self.value, other.value) {
                (Some(left), Some(right)) => Some(left.saturating_add(right)),
                _ => None,
            }
        };
        self.observed = true;
    }

    fn value(self) -> Option<i64> {
        if self.observed { self.value } else { Some(0) }
    }
}

#[derive(Clone, Copy, Default)]
struct Known(i64);

impl Known {
    fn of(value: Option<i64>) -> Self {
        Self(value.unwrap_or(0))
    }

    fn add_known(&mut self, other: Self) {
        self.0 = self.0.saturating_add(other.0);
    }

    fn value(self) -> i64 {
        self.0.max(0)
    }
}

#[derive(Default)]
struct Totals {
    input: Sum,
    output: Sum,
    reasoning: Sum,
    cached: Sum,
    cache_write: Sum,
    long_cache_write: Sum,
    cost: Sum,
}

impl Totals {
    fn add(&mut self, row: &ReceiptRow) {
        if !row.has_receipt {
            return;
        }
        self.input.add(row.input_tokens);
        self.output.add(row.output_tokens);
        self.reasoning.add(row.reasoning_tokens);
        self.cached.add(row.cached_input_tokens);
        self.cache_write.add(row.cache_write_tokens);
        self.long_cache_write.add(row.long_cache_write_tokens);
        let free = [
            row.input_tokens,
            row.output_tokens,
            row.reasoning_tokens,
            row.cached_input_tokens,
            row.cache_write_tokens,
        ]
        .into_iter()
        .all(|count| count == Some(0));
        if row.cost_microusd.is_some() || !free {
            self.cost.add(row.cost_microusd);
        }
    }

    fn add_totals(&mut self, source: &Self) {
        self.input.add_sum(source.input);
        self.output.add_sum(source.output);
        self.reasoning.add_sum(source.reasoning);
        self.cached.add_sum(source.cached);
        self.cache_write.add_sum(source.cache_write);
        self.long_cache_write.add_sum(source.long_cache_write);
        self.cost.add_sum(source.cost);
    }

    fn usage(&self) -> Value {
        let mut usage = json!({"tokens": {
            "input": self.input.value(),
            "output": self.output.value(),
            "reasoning": self.reasoning.value(),
            "cache_read": self.cached.value(),
            "cache_write": self.cache_write.value(),
            "long_cache_write": self.long_cache_write.value()
        }});
        if self.cost.observed
            && let Some(cost) = self.cost.value
        {
            usage["cost"] = json!({"usd_micros": cost, "source": "provider"});
        }
        usage
    }
}

struct Visit {
    node: String,
    model: Option<Value>,
    started_ms: Option<i64>,
    state: &'static str,
    wall_ms: Known,
    tool_ms: Known,
    inference_ms: Known,
    order: (i32, i64, i32, i64),
    totals: Totals,
}

struct Node {
    name: String,
    visits: usize,
    wall_ms: Known,
    tool_ms: Known,
    inference_ms: Known,
    totals: Totals,
    latest: (i32, i64, i32, i64),
    model_order: Option<(i32, i64, i32, i64)>,
    model: Option<Value>,
    started_ms: Option<i64>,
    state: &'static str,
}

impl Node {
    fn new(visit: Visit) -> Self {
        Self {
            name: visit.node,
            visits: 1,
            wall_ms: visit.wall_ms,
            tool_ms: visit.tool_ms,
            inference_ms: visit.inference_ms,
            totals: visit.totals,
            latest: visit.order,
            model_order: visit.model.as_ref().map(|_| visit.order),
            model: visit.model,
            started_ms: visit.started_ms,
            state: visit.state,
        }
    }

    fn add(&mut self, visit: Visit) {
        self.visits = self.visits.saturating_add(1);
        self.wall_ms.add_known(visit.wall_ms);
        self.tool_ms.add_known(visit.tool_ms);
        self.inference_ms.add_known(visit.inference_ms);
        self.totals.add_totals(&visit.totals);
        if visit.order >= self.latest {
            self.latest = visit.order;
            self.started_ms = visit.started_ms;
            self.state = visit.state;
        }
        if visit.model.is_some() && self.model_order.is_none_or(|order| visit.order >= order) {
            self.model_order = Some(visit.order);
            self.model = visit.model;
        }
    }
}

impl RunRecords for StoredRuns {
    fn run_usage(
        &self,
        scope: Scope,
        run_id: Uuid,
    ) -> BoxFuture<Result<Option<Value>, RunApiError>> {
        let pool = self.0.clone();
        Box::pin(async move {
            let run = sqlx::query_as::<_, RunRow>(
                "SELECT CASE
                     WHEN f.finished_at IS NOT NULL THEN
                         (extract(epoch FROM f.finished_at - f.created_at) * 1000)::bigint
                     WHEN f.status = 'running' THEN
                         (extract(epoch FROM now() - f.created_at) * 1000)::bigint
                     ELSE NULL
                 END AS wall_ms
                 FROM public.scarlett_api_runs m
                 JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
                 WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
            )
            .bind(&scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(run_id)
            .fetch_optional(&pool)
            .await
            .map_err(read_error)?;
            let Some(run) = run else {
                return Ok(None);
            };
            let receipts = receipts(&pool, &scope, Some(run_id), None, false).await?;
            Ok(Some(run_usage(run.wall_ms, receipts)?))
        })
    }

    fn aggregate_usage(
        &self,
        scope: Scope,
        window: UsageWindow,
    ) -> BoxFuture<Result<Value, RunApiError>> {
        let pool = self.0.clone();
        Box::pin(async move {
            let totals = sqlx::query_as::<_, AggregateRow>(
                "SELECT COUNT(*)::bigint AS runs,
                        COALESCE(SUM((extract(epoch FROM f.finished_at - f.created_at) * 1000)::bigint), 0)::bigint AS wall_ms
                 FROM public.scarlett_api_runs m
                 JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
                 WHERE m.org = $1 AND m.project_id = $2 AND f.finished_at IS NOT NULL
                   AND ($3::timestamptz IS NULL OR f.created_at >= $3)
                   AND ($4::timestamptz IS NULL OR f.created_at < $4)",
            )
            .bind(&scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(window.start)
            .bind(window.end)
            .fetch_one(&pool)
            .await
            .map_err(read_error)?;
            let receipts = receipts(&pool, &scope, None, Some(window), true).await?;
            aggregate_usage(totals, receipts)
        })
    }

    fn insight_runs(&self, scope: Scope) -> BoxFuture<Result<Vec<Value>, RunApiError>> {
        let pool = self.0.clone();
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT m.run_id, m.workflow, f.status,
                        (extract(epoch FROM m.created_at) * 1000000)::bigint AS created_at,
                        extract(epoch FROM f.finished_at - m.created_at)::float8 AS duration_seconds
                 FROM public.scarlett_api_runs m
                 JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
                 WHERE m.org = $1 AND m.project_id = $2
                 LIMIT $3",
            )
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(MAX_RUNS as i64 + 1)
            .fetch_all(&pool)
            .await
            .map_err(read_error)?;
            if rows.len() > MAX_RUNS {
                return Err(RunApiError::QueryRejected(format!(
                    "This project has more than {MAX_RUNS} runs, which is more than an insight query can read"
                )));
            }
            rows.iter().map(run).collect()
        })
    }
}

async fn receipts(
    pool: &PgPool,
    scope: &Scope,
    run_id: Option<Uuid>,
    window: Option<UsageWindow>,
    completed_only: bool,
) -> Result<Vec<ReceiptRow>, RunApiError> {
    let rows = sqlx::query_as::<_, ReceiptRow>(
        "SELECT s.run_id, s.execution, s.firing, s.attempt, (r.run_id IS NOT NULL) AS has_receipt,
                s.body, s.state AS step_state,
                CASE
                    WHEN s.started_at IS NULL THEN NULL
                    WHEN s.finished_at IS NOT NULL THEN
                        (extract(epoch FROM s.finished_at - s.started_at) * 1000)::bigint
                    WHEN s.state = 'running' AND f.status = 'running' THEN
                        (extract(epoch FROM now() - s.started_at) * 1000)::bigint
                    ELSE NULL
                END AS step_ms,
                (extract(epoch FROM s.started_at) * 1000)::bigint AS step_started_ms,
                r.provider, r.model, r.input_tokens, r.output_tokens,
                r.cached_input_tokens, r.cache_write_tokens, r.long_cache_write_tokens,
                r.reasoning_tokens,
                (extract(epoch FROM r.started_at) * 1000)::bigint AS started_ms,
                CASE
                    WHEN r.run_id IS NULL OR r.started_at IS NULL THEN NULL
                    WHEN r.finished_at IS NOT NULL THEN
                        (extract(epoch FROM r.finished_at - r.started_at) * 1000)::bigint
                    WHEN s.state = 'running' AND f.status = 'running' THEN
                        (extract(epoch FROM now() - r.started_at) * 1000)::bigint
                    ELSE NULL
                END AS duration_ms,
                r.cost_microusd
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         JOIN flow.step s ON s.run_id = f.run_id
         LEFT JOIN flow.model_receipt r ON r.run_id = s.run_id AND r.execution = s.execution
           AND r.firing = s.firing AND r.attempt = s.attempt
         WHERE m.org = $1 AND m.project_id = $2
           AND ($3::uuid IS NULL OR m.run_id = $3)
           AND ($4::timestamptz IS NULL OR f.created_at >= $4)
           AND ($5::timestamptz IS NULL OR f.created_at < $5)
           AND ($6::boolean = false OR f.finished_at IS NOT NULL)
         ORDER BY s.run_id, s.execution, s.firing, s.attempt
         LIMIT $7",
    )
    .bind(&scope.org_id)
    .bind(scope.project_id.to_string())
    .bind(run_id)
    .bind(window.map(|window| window.start).unwrap_or(None))
    .bind(window.map(|window| window.end).unwrap_or(None))
    .bind(completed_only)
    .bind(MAX_RECEIPTS as i64 + 1)
    .fetch_all(pool)
    .await
    .map_err(read_error)?;
    if rows.len() > MAX_RECEIPTS {
        return Err(RunApiError::QueryRejected(format!(
            "This project has more than {MAX_RECEIPTS} model receipts, which is more than a usage query can read"
        )));
    }
    Ok(rows)
}

fn visits(rows: Vec<ReceiptRow>) -> Result<Vec<Visit>, RunApiError> {
    rows.into_iter().map(visit).collect()
}

fn visit(row: ReceiptRow) -> Result<Visit, RunApiError> {
    let body = scarlett_runtime::flow::store::codec::unpack(&row.body)?;
    let job: Job = serde_json::from_str(&body)
        .map_err(|_| RunApiError::Internal("a stored workflow step is invalid".into()))?;
    let started_ms = row.started_ms.or(row.step_started_ms);
    if row.step_ms.is_none() && matches!(row.step_state.as_str(), "done" | "dropped") {
        tracing::warn!(
            run = %row.run_id,
            execution = row.execution,
            firing = row.firing,
            attempt = row.attempt,
            "terminal step without a recorded time"
        );
    }
    let step_ms = Known::of(row.step_ms);
    let tool_ms = if matches!(job.kind.as_str(), "process" | "judge") {
        step_ms
    } else {
        Known::default()
    };
    let wall_ms = if row.step_ms.is_some() {
        step_ms
    } else {
        Known::of(row.duration_ms)
    };
    let inference_ms = Known::of(row.duration_ms);
    let model = match (row.provider.as_deref(), row.model.as_deref()) {
        (Some(provider), Some(model)) => Some(json!({
            "provider": provider,
            "model_id": model,
            "speed": Value::Null
        })),
        _ => None,
    };
    let state = match row.step_state.as_str() {
        "queued" => "pending",
        "running" => "running",
        "done" => "succeeded",
        "dropped" => "failed",
        _ => return Err(RunApiError::Internal("unknown step state".into())),
    };
    let mut totals = Totals::default();
    totals.add(&row);
    Ok(Visit {
        node: job.node,
        model,
        started_ms,
        state,
        wall_ms,
        tool_ms,
        inference_ms,
        order: (
            row.execution,
            row.firing,
            row.attempt,
            started_ms.unwrap_or(0),
        ),
        totals,
    })
}

fn run_usage(wall_ms: Option<i64>, rows: Vec<ReceiptRow>) -> Result<Value, RunApiError> {
    let visits = visits(rows)?;
    let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
    let mut models: BTreeMap<(String, String), (i64, Totals)> = BTreeMap::new();
    let mut totals = Totals::default();
    let mut inference_ms = Known::default();
    let mut tool_ms = Known::default();
    for visit in visits {
        totals.add_totals(&visit.totals);
        inference_ms.add_known(visit.inference_ms);
        tool_ms.add_known(visit.tool_ms);
        if let Some(model) = &visit.model {
            let key = (
                model["provider"].as_str().unwrap_or_default().to_owned(),
                model["model_id"].as_str().unwrap_or_default().to_owned(),
            );
            let entry = models.entry(key).or_insert_with(|| (0, Totals::default()));
            entry.0 = entry.0.saturating_add(1);
            entry.1.add_totals(&visit.totals);
        }
        if let Some(node) = nodes.get_mut(&visit.node) {
            node.add(visit);
        } else {
            nodes.insert(visit.node.clone(), Node::new(visit));
        }
    }
    let stages = nodes
        .into_values()
        .map(|node| {
            let started_at = node
                .started_ms
                .map(jiff::Timestamp::from_millisecond)
                .transpose()
                .map_err(|_| RunApiError::Internal("a stored time is out of range".into()))?
                .map(timestamp);
            Ok(json!({
                "stage": {"id": node.name, "name": node.name},
                "model": node.model,
                "usage": node.totals.usage(),
                "timing": timing(
                    node.wall_ms.value(),
                    node.inference_ms.value(),
                    node.tool_ms.value(),
                    node.state == "running",
                ),
                "started_at": started_at,
                "state": node.state
            }))
        })
        .collect::<Result<Vec<_>, RunApiError>>()?;
    Ok(json!({
        "stages": stages,
        "totals": {
            "timing": timing(
                Known::of(wall_ms).value(),
                inference_ms.value(),
                tool_ms.value(),
                false,
            ),
            "usage": totals.usage()
        },
        "by_model": by_model(models)
    }))
}

fn aggregate_usage(totals: AggregateRow, rows: Vec<ReceiptRow>) -> Result<Value, RunApiError> {
    let visits = visits(rows)?;
    let mut usage = Totals::default();
    let mut inference_ms = Known::default();
    let mut tool_ms = Known::default();
    let mut models: BTreeMap<(String, String), (i64, Totals)> = BTreeMap::new();
    for visit in visits {
        usage.add_totals(&visit.totals);
        inference_ms.add_known(visit.inference_ms);
        tool_ms.add_known(visit.tool_ms);
        if let Some(model) = visit.model {
            let key = (
                model["provider"].as_str().unwrap_or_default().to_owned(),
                model["model_id"].as_str().unwrap_or_default().to_owned(),
            );
            let entry = models.entry(key).or_insert_with(|| (0, Totals::default()));
            entry.0 = entry.0.saturating_add(1);
            entry.1.add_totals(&visit.totals);
        }
    }
    Ok(json!({
        "totals": {
            "runs": totals.runs,
            "usage": usage.usage(),
            "timing": timing(
                totals.wall_ms.max(0),
                inference_ms.value(),
                tool_ms.value(),
                false,
            )
        },
        "by_model": by_model(models)
    }))
}

fn by_model(models: BTreeMap<(String, String), (i64, Totals)>) -> Vec<Value> {
    models
        .into_iter()
        .map(|((provider, model_id), (stages, totals))| {
            json!({
                "model": {"provider": provider, "model_id": model_id, "speed": Value::Null},
                "stages": stages,
                "usage": totals.usage()
            })
        })
        .collect()
}

fn timing(wall_ms: i64, inference_ms: i64, tool_ms: i64, clamp_to_wall: bool) -> Value {
    let wall_ms = wall_ms.max(0);
    let inference_ms = inference_ms.max(0);
    let tool_ms = tool_ms.max(0);
    let active_ms = inference_ms.saturating_add(tool_ms);
    let active_ms = if clamp_to_wall {
        active_ms.min(wall_ms)
    } else {
        active_ms
    };
    json!({
        "wall_time_ms": wall_ms,
        "inference_time_ms": inference_ms,
        "tool_time_ms": tool_ms,
        "active_time_ms": active_ms
    })
}

fn read_error(error: sqlx::Error) -> RunApiError {
    let missing = error
        .as_database_error()
        .and_then(|found| found.code())
        .is_some_and(|code| matches!(code.as_ref(), "42P01" | "3F000"));
    if missing {
        RunApiError::Unavailable("Run records are not installed on this server".into())
    } else {
        RunApiError::Database(error)
    }
}

fn run(row: &PgRow) -> Result<Value, RunApiError> {
    let stored: String = row.try_get("status")?;
    let status = match stored.as_str() {
        "running" => "running",
        "success" => "succeeded",
        "failed" | "cancelled" | "halted" => "failed",
        _ => return Err(RunApiError::Internal(format!("unknown run status {stored}"))),
    };
    let created_at = jiff::Timestamp::from_microsecond(row.try_get("created_at")?)
        .map_err(|_| RunApiError::Internal("a stored time is out of range".into()))?;
    Ok(json!({
        "id": uuid_to_ulid(row.try_get("run_id")?).to_string(),
        "workflow_name": row.try_get::<Option<String>, _>("workflow")?,
        "status": status,
        "duration_seconds": row.try_get::<Option<f64>, _>("duration_seconds")?,
        "created_at": timestamp(created_at),
    }))
}
