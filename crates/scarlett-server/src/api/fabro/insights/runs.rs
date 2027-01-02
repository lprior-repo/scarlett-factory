use std::collections::BTreeMap;

use scarlett_runtime::api_runs::uuid_to_ulid;
use scarlett_runtime::flow::steps::Job;
use serde_json::{Value, json};
use sqlx::Row;
use sqlx::postgres::{PgPool, PgRow};
use uuid::Uuid;

use super::{BoxFuture, FabroError, RunRecords, Scope, UsageWindow, timestamp};

pub(super) const MAX_RUNS: usize = 10_000;
const MAX_RECEIPTS: usize = 100_000;

pub struct StoredRuns(pub PgPool);

#[derive(sqlx::FromRow)]
struct AggregateRow {
    runs: i64,
    wall_ms: i64,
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
    provider: Option<String>,
    model: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    started_ms: Option<i64>,
    duration_ms: Option<i64>,
    cost_microusd: Option<i64>,
}

#[derive(Default)]
struct Totals {
    input: i64,
    output: i64,
    reasoning: i64,
    cached: i64,
    cost: i64,
    cost_complete: bool,
    token_bearing: bool,
    inference_ms: i64,
}

impl Totals {
    fn add(&mut self, row: &ReceiptRow) {
        let input = row.input_tokens.unwrap_or(0);
        let output = row.output_tokens.unwrap_or(0);
        let reasoning = row.reasoning_tokens.unwrap_or(0);
        let cached = row.cached_input_tokens.unwrap_or(0);
        self.input = self.input.saturating_add(input);
        self.output = self.output.saturating_add(output);
        self.reasoning = self.reasoning.saturating_add(reasoning);
        self.cached = self.cached.saturating_add(cached);
        if row.has_receipt {
            self.inference_ms = self
                .inference_ms
                .saturating_add(row.duration_ms.unwrap_or(0).max(0));
        }
        let tokens = input > 0 || output > 0 || reasoning > 0 || cached > 0;
        if tokens {
            self.token_bearing = true;
            self.cost_complete &= row.cost_microusd.is_some();
        }
        if let Some(cost) = row.cost_microusd {
            self.cost = self.cost.saturating_add(cost);
        }
    }

    fn usage(&self) -> Value {
        let mut usage = json!({"tokens": {
            "input": self.input,
            "output": self.output,
            "reasoning": self.reasoning,
            "cache_read": self.cached
        }});
        if self.token_bearing && self.cost_complete {
            usage["cost"] = json!({"usd_micros": self.cost, "source": "provider"});
        }
        usage
    }
}

struct Visit {
    node: String,
    model: Option<Value>,
    started_ms: Option<i64>,
    state: &'static str,
    duration_ms: i64,
    order: (i32, i64, i32, i64),
    totals: Totals,
}

struct Node {
    name: String,
    visits: usize,
    duration_ms: i64,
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
            duration_ms: visit.duration_ms,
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
        self.duration_ms = self.duration_ms.saturating_add(visit.duration_ms);
        add_totals(&mut self.totals, &visit.totals);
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

fn add_totals(target: &mut Totals, source: &Totals) {
    target.input = target.input.saturating_add(source.input);
    target.output = target.output.saturating_add(source.output);
    target.reasoning = target.reasoning.saturating_add(source.reasoning);
    target.cached = target.cached.saturating_add(source.cached);
    target.cost = target.cost.saturating_add(source.cost);
    target.cost_complete &= source.cost_complete;
    target.token_bearing |= source.token_bearing;
    target.inference_ms = target.inference_ms.saturating_add(source.inference_ms);
}

impl RunRecords for StoredRuns {
    fn run_usage(
        &self,
        scope: Scope,
        run_id: Uuid,
    ) -> BoxFuture<Result<Option<Value>, FabroError>> {
        let pool = self.0.clone();
        Box::pin(async move {
            let run = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (
                     SELECT 1 FROM public.scarlett_api_runs m
                     JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
                     WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
                 )",
            )
            .bind(&scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .map_err(read_error)?;
            if !run {
                return Ok(None);
            }
            let receipts = receipts(&pool, &scope, Some(run_id), None, false).await?;
            Ok(Some(run_usage(receipts)?))
        })
    }

    fn aggregate_usage(
        &self,
        scope: Scope,
        window: UsageWindow,
    ) -> BoxFuture<Result<Value, FabroError>> {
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

    fn insight_runs(&self, scope: Scope) -> BoxFuture<Result<Vec<Value>, FabroError>> {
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
                return Err(FabroError::QueryRejected(format!(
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
) -> Result<Vec<ReceiptRow>, FabroError> {
    let rows = sqlx::query_as::<_, ReceiptRow>(
        "SELECT s.run_id, s.execution, s.firing, s.attempt, (r.run_id IS NOT NULL) AS has_receipt,
                s.body, s.state AS step_state,
                r.provider, r.model, r.input_tokens, r.output_tokens,
                r.cached_input_tokens, r.reasoning_tokens,
                (extract(epoch FROM r.started_at) * 1000)::bigint AS started_ms,
                (extract(epoch FROM COALESCE(r.finished_at, now()) - r.started_at) * 1000)::bigint AS duration_ms,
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
        return Err(FabroError::QueryRejected(format!(
            "This project has more than {MAX_RECEIPTS} model receipts, which is more than a usage query can read"
        )));
    }
    Ok(rows)
}

fn visits(rows: Vec<ReceiptRow>) -> Result<Vec<Visit>, FabroError> {
    rows.into_iter().map(visit).collect()
}

fn visit(row: ReceiptRow) -> Result<Visit, FabroError> {
    let body = scarlett_runtime::flow::store::codec::unpack(&row.body)?;
    let job: Job = serde_json::from_str(&body)
        .map_err(|_| FabroError::Internal("a stored workflow step is invalid".into()))?;
    let started_ms = row.started_ms;
    let duration_ms = if row.has_receipt {
        row.duration_ms.unwrap_or(0).max(0)
    } else {
        0
    };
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
        _ => return Err(FabroError::Internal("unknown step state".into())),
    };
    let mut totals = Totals {
        cost_complete: true,
        ..Totals::default()
    };
    totals.add(&row);
    Ok(Visit {
        node: job.node,
        model,
        started_ms,
        state,
        duration_ms,
        order: (
            row.execution,
            row.firing,
            row.attempt,
            started_ms.unwrap_or(0),
        ),
        totals,
    })
}

fn run_usage(rows: Vec<ReceiptRow>) -> Result<Value, FabroError> {
    let visits = visits(rows)?;
    let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
    let mut models: BTreeMap<(String, String), (i64, Totals)> = BTreeMap::new();
    let mut totals = Totals {
        cost_complete: true,
        ..Totals::default()
    };
    let mut wall_ms = 0_i64;
    for visit in visits {
        wall_ms = wall_ms.saturating_add(visit.duration_ms);
        add_totals(&mut totals, &visit.totals);
        if let Some(model) = &visit.model {
            let key = (
                model["provider"].as_str().unwrap_or_default().to_owned(),
                model["model_id"].as_str().unwrap_or_default().to_owned(),
            );
            let entry = models.entry(key).or_insert_with(|| {
                (
                    0,
                    Totals {
                        cost_complete: true,
                        ..Totals::default()
                    },
                )
            });
            entry.0 = entry.0.saturating_add(1);
            add_totals(&mut entry.1, &visit.totals);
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
                .map_err(|_| FabroError::Internal("a stored time is out of range".into()))?
                .map(timestamp);
            Ok(json!({
                "stage": {"id": node.name, "name": node.name},
                "model": node.model,
                "usage": node.totals.usage(),
                "timing": timing(node.duration_ms, node.totals.inference_ms),
                "started_at": started_at,
                "state": node.state
            }))
        })
        .collect::<Result<Vec<_>, FabroError>>()?;
    Ok(json!({
        "stages": stages,
        "totals": {
            "timing": timing(wall_ms, totals.inference_ms),
            "usage": totals.usage()
        },
        "by_model": by_model(models)
    }))
}

fn aggregate_usage(totals: AggregateRow, rows: Vec<ReceiptRow>) -> Result<Value, FabroError> {
    let visits = visits(rows)?;
    let mut usage = Totals {
        cost_complete: true,
        ..Totals::default()
    };
    let mut models: BTreeMap<(String, String), (i64, Totals)> = BTreeMap::new();
    for visit in visits {
        add_totals(&mut usage, &visit.totals);
        if let Some(model) = visit.model {
            let key = (
                model["provider"].as_str().unwrap_or_default().to_owned(),
                model["model_id"].as_str().unwrap_or_default().to_owned(),
            );
            let entry = models.entry(key).or_insert_with(|| {
                (
                    0,
                    Totals {
                        cost_complete: true,
                        ..Totals::default()
                    },
                )
            });
            entry.0 = entry.0.saturating_add(1);
            add_totals(&mut entry.1, &visit.totals);
        }
    }
    Ok(json!({
        "totals": {
            "runs": totals.runs,
            "usage": usage.usage(),
            "timing": timing(totals.wall_ms, usage.inference_ms)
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

fn timing(wall_ms: i64, inference_ms: i64) -> Value {
    json!({
        "wall_time_ms": wall_ms.max(0),
        "inference_time_ms": inference_ms.max(0),
        "tool_time_ms": 0,
        "active_time_ms": inference_ms.max(0)
    })
}

fn read_error(error: sqlx::Error) -> FabroError {
    let missing = error
        .as_database_error()
        .and_then(|found| found.code())
        .is_some_and(|code| matches!(code.as_ref(), "42P01" | "3F000"));
    if missing {
        FabroError::Unavailable("Run records are not installed on this server".into())
    } else {
        FabroError::Database(error)
    }
}

fn run(row: &PgRow) -> Result<Value, FabroError> {
    let stored: String = row.try_get("status")?;
    let status = match stored.as_str() {
        "running" => "running",
        "success" => "succeeded",
        "failed" | "cancelled" | "halted" => "failed",
        _ => return Err(FabroError::Internal(format!("unknown run status {stored}"))),
    };
    let created_at = jiff::Timestamp::from_microsecond(row.try_get("created_at")?)
        .map_err(|_| FabroError::Internal("a stored time is out of range".into()))?;
    Ok(json!({
        "id": uuid_to_ulid(row.try_get("run_id")?).to_string(),
        "workflow_name": row.try_get::<Option<String>, _>("workflow")?,
        "status": status,
        "duration_seconds": row.try_get::<Option<f64>, _>("duration_seconds")?,
        "created_at": timestamp(created_at),
    }))
}
