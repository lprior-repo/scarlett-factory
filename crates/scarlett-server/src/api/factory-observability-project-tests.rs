use std::{error::Error, time::Duration};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

use super::{
    observability_scope::{PROJECT_HEADER, RequireProjectForTest},
    observability_traces::delta_tests::{
        Fixture, fixture, router_for, router_without_local_store,
    },
};

#[path = "factory-observability-project-tests-analytics.rs"]
mod analytics;
#[path = "factory-observability-project-tests-discovery.rs"]
mod discovery;
#[path = "factory-observability-project-tests-scope.rs"]
mod scope;
#[path = "factory-observability-project-tests-signals.rs"]
mod signals;
#[path = "factory-observability-project-tests-disabled.rs"]
mod disabled;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const REQUEST_LIMIT: Duration = Duration::from_secs(30);
const HOUR_0: &str = "2026-01-01T00:00:00.000Z";
const HOUR_1: &str = "2026-01-01T01:00:00.000Z";
const PROJECT_A: Uuid = Uuid::from_u128(0xa100_0000_0000_4000_8000_0000_0000_0001);
const PROJECT_B: Uuid = Uuid::from_u128(0xb200_0000_0000_4000_8000_0000_0000_0002);

struct Lab {
    fixture: Fixture,
    router: Router,
}

impl Lab {
    async fn start() -> TestResult<Self> {
        let fixture = fixture().await?;
        for (project, organization) in [(PROJECT_A, "local"), (PROJECT_B, "local")] {
            insert_project(&fixture.pool, project, organization).await?;
        }
        let router = router_for(&fixture)
            .await?
            .layer(Extension(RequireProjectForTest));
        Ok(Self { fixture, router })
    }

    async fn seeded() -> TestResult<Self> {
        let lab = Self::start().await?;
        for (prefix, project, factor, environments) in [
            ("a", Some(PROJECT_A), 1, ["prod", "staging"]),
            ("b", Some(PROJECT_B), 100, ["foreign", "foreign"]),
            ("n", None, 1000, ["unassigned", "unassigned"]),
        ] {
            seed_signals(lab.pool(), prefix, project, factor, environments).await?;
        }
        Ok(lab)
    }

    fn pool(&self) -> &PgPool {
        &self.fixture.pool
    }

    async fn get(&self, project: Uuid, path: &str) -> TestResult<Value> {
        ok(self.send(Method::GET, project, path, None).await?)
    }

    async fn post(&self, project: Uuid, path: &str, body: Value) -> TestResult<Value> {
        ok(self.send(Method::POST, project, path, Some(body)).await?)
    }

    async fn send(
        &self,
        method: Method,
        project: Uuid,
        path: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        send(&self.router, method, path, Some(&project.to_string()), body).await
    }

    async fn disabled() -> TestResult<Self> {
        let fixture = fixture().await?;
        insert_project(&fixture.pool, PROJECT_A, "local").await?;
        let router = router_without_local_store(&fixture).layer(Extension(RequireProjectForTest));
        Ok(Self { fixture, router })
    }
}

fn ok((status, body): (StatusCode, Value)) -> TestResult<Value> {
    if status == StatusCode::OK {
        Ok(body)
    } else {
        Err(format!("expected 200, received {status}: {body}").into())
    }
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost");
    if let Some(project) = project {
        request = request.header(PROJECT_HEADER, project);
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?,
        None => request.body(Body::empty())?,
    };
    let response = tokio::time::timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
    let body = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{status}: {error}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, body))
}

async fn insert_project(pool: &PgPool, id: Uuid, organization: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ($1, $2, 'local', $3, now(), now())",
    )
    .bind(id)
    .bind(organization)
    .bind(id.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_signal<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    project: Option<Uuid>,
    kind: &str,
    id: &str,
    timestamp: &str,
    mut payload: Value,
) -> TestResult {
    payload[format!("{kind}Id")] = json!(id);
    payload["timestamp"] = json!(timestamp);
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id)
         VALUES ($1, $2, $3, $4::text::timestamptz, $5)",
    )
    .bind(kind)
    .bind(id)
    .bind(payload)
    .bind(timestamp)
    .bind(project)
    .execute(executor)
    .await?;
    Ok(())
}

async fn seed_signals(
    pool: &PgPool,
    prefix: &str,
    project: Option<Uuid>,
    factor: i64,
    [first, second]: [&str; 2],
) -> TestResult {
    let rows = [
        (1, "2026-01-01T00:00:00.000Z", first),
        (2, "2026-01-01T00:30:00.000Z", first),
        (3, "2026-01-01T01:10:00.000Z", second),
    ];
    for ((index, timestamp, environment), (metric, cost, score, feedback, level)) in
        rows.into_iter().zip([
            (10, 1, 1, 1, "info"),
            (20, 2, 2, 3, "error"),
            (40, 3, 6, 5, "info"),
        ])
    {
        for (kind, payload) in [
            (
                "metric",
                json!({"name":"latency","value":metric * factor,"estimatedCost":cost * factor,"costUnit":"USD","environment":environment}),
            ),
            (
                "log",
                json!({"level":level,"message":format!("{prefix} line {index}"),"runId":format!("run-{}", index % 2),"serviceName":"svc","environment":environment}),
            ),
            (
                "score",
                json!({"traceId":"trace-1","scorerId":"acc","score":score * factor,"environment":environment}),
            ),
            (
                "feedback",
                json!({"traceId":"trace-1","feedbackType":"rating","value":feedback * factor,"environment":environment}),
            ),
        ] {
            let id = format!("{prefix}-{kind}-{index}");
            insert_signal(pool, project, kind, &id, timestamp, payload).await?;
        }
    }
    insert_signal(
        pool,
        project,
        "feedback",
        &format!("{prefix}-feedback-text"),
        "2026-01-01T00:10:00.000Z",
        json!({"traceId":"trace-1","feedbackType":"rating","value":"text","environment":first,"reviewStatus":"reviewed"}),
    )
    .await
}

fn decimals(value: Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, |number| json!(number)),
        Value::Array(items) => items.into_iter().map(decimals).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(key, value)| (key, decimals(value)))
            .collect(),
        other => other,
    }
}

fn field_values(body: &Value, list: &str, field: &str) -> TestResult<Vec<String>> {
    body[list]
        .as_array()
        .ok_or_else(|| format!("missing {list}: {body}"))?
        .iter()
        .map(|item| {
            item[field]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("missing {field}: {item}").into())
        })
        .collect()
}
