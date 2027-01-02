use std::{error::Error, time::Duration};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tower::ServiceExt as _;

use crate::units::{
    observability_store::LocalObservabilityForTest,
    observability_traces::delta_tests::{fixture, router_for},
    stored_judge_runtime::StoredJudgeConfig,
};

const TRACE: &str = "trace-score-mounted";
const SPAN: &str = "trace-score-root";
const OTHER_SPAN: &str = "trace-score-root-other";
const PROJECT: &str = "a1100000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "a1100000-0000-4000-8000-000000000002";
const SCORER: &str = "trace-score-judge";
const RETIRED_SCORER: &str = "trace-score-retired-judge";
const SCORER_NAME: &str = "Trace score judge";
const REASON: &str = "The trace output is supported by the input.";
const REQUEST_LIMIT: Duration = Duration::from_secs(5);

type TestResult<T = (), E = Box<dyn Error>> = Result<T, E>;

struct ModelCall {
    body: Value,
    reply: oneshot::Sender<Value>,
}

struct Gateway {
    config: StoredJudgeConfig,
    calls: mpsc::Receiver<ModelCall>,
    task: JoinHandle<()>,
}

impl Gateway {
    async fn start() -> TestResult<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let config = StoredJudgeConfig::gateway(
            &format!("http://{}/v1", listener.local_addr()?),
            "fixture-key",
        )?;
        let (send, calls) = mpsc::channel(2);
        let app = Router::new()
            .route("/v1/chat/completions", axum::routing::post(model))
            .with_state(send);
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            config,
            calls,
            task,
        })
    }

    async fn next(&mut self) -> TestResult<ModelCall> {
        Ok(timeout(REQUEST_LIMIT, self.calls.recv())
            .await?
            .ok_or("trace judge gateway stopped")?)
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn model(
    State(send): State<mpsc::Sender<ModelCall>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-key");
    let (reply, wait) = oneshot::channel();
    if send.send(ModelCall { body, reply }).await.is_err() {
        return axum::response::Response::new(Body::empty());
    }
    axum::Json(wait.await.unwrap_or(Value::Null)).into_response()
}

fn answer(call: ModelCall) {
    let _ = call.reply.send(json!({
        "choices":[{"finish_reason":"stop","message":{"content":json!({
            "score":0.75,"reason":REASON
        }).to_string()}}],
        "usage":{"total_tokens":12}
    }));
}

async fn insert_projects(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO public.projects
           (id,org_id,created_by,name,created_at,updated_at)
           VALUES ($1::uuid,'local','local','Trace score project',now(),now()),
                  ($2::uuid,'local','local','Other trace score project',now(),now())"#,
    )
    .bind(PROJECT)
    .bind(OTHER_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_span(pool: &PgPool, project_id: &str, span_id: &str, output: Value) -> TestResult {
    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
           ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt",input,output,
            "userId","organizationId",project_id)
           VALUES ($1,$2,'Trace scoring root','agent_run',false,now(),now(),$3,$4,'local','local',$5::uuid)"#,
    )
    .bind(TRACE)
    .bind(span_id)
    .bind(json!({"messages":[{"role":"user","content":"Was this answer grounded?"}]}))
    .bind(output)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_fixture(pool: &PgPool) -> TestResult {
    insert_projects(pool).await?;
    insert_span(
        pool,
        PROJECT,
        SPAN,
        json!({"text":"The answer cites the supplied evidence."}),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorer_definitions
           (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
           VALUES ($1,'published',$2,'local','local',$3,now(),now())"#,
    )
    .bind(SCORER)
    .bind(format!("{SCORER}-v1"))
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorer_definition_versions
           (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"scoreRange","createdAt")
           VALUES ($1,$2,1,$3,'llm-judge',$4,$5,$6,now())"#,
    )
    .bind(format!("{SCORER}-v1"))
    .bind(SCORER)
    .bind(SCORER_NAME)
    .bind(json!({"provider":"openai","name":"fixture-judge"}))
    .bind("Judge the trace output against its recorded input.")
    .bind(json!({"min":0.0,"max":1.0}))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorer_definitions
           (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
           VALUES ($1,'published',$2,'local','local',$3,now(),now())"#,
    )
    .bind(RETIRED_SCORER)
    .bind(format!("{RETIRED_SCORER}-v1"))
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorer_definition_versions
           (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"scoreRange","createdAt")
           VALUES ($1,$2,1,'Retired trace judge','llm-judge',$3,$4,$5,now())"#,
    )
    .bind(format!("{RETIRED_SCORER}-v1"))
    .bind(RETIRED_SCORER)
    .bind(json!({"provider":"scarlett","name":"openai/fixture-judge"}))
    .bind("Judge the trace output against its recorded input.")
    .bind(json!({"min":0.0,"max":1.0}))
    .execute(pool)
    .await?;
    Ok(())
}

async fn post_with_project(
    router: &Router,
    body: Value,
    project_id: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/observability/traces/score")
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(project_id) = project_id {
        builder = builder.header("x-scarlett-project", project_id);
    }
    let request = builder.body(Body::from(serde_json::to_vec(&body)?))?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let body = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    Ok((status, serde_json::from_slice(&body)?))
}

async fn post(router: &Router, body: Value) -> TestResult<(StatusCode, Value)> {
    post_with_project(router, body, Some(PROJECT)).await
}

fn request(scorer_name: &str) -> Value {
    json!({"scorerName":scorer_name,"targets":[{"traceId":TRACE}]})
}

#[tokio::test]
async fn mounted_trace_scoring_persists_real_judge_result_and_rejects_missing_scorers() -> TestResult
{
    let fixture = fixture().await?;
    insert_fixture(&fixture.pool).await?;
    let mut gateway = Gateway::start().await?;
    let router = router_for(&fixture)
        .await?
        .layer(axum::Extension(LocalObservabilityForTest))
        .layer(axum::Extension(gateway.config.clone()));

    let (status, body) = post(&router, request(SCORER)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"status":"success","message":"Scoring started for 1 trace","traceCount":1})
    );
    let call = gateway.next().await?;
    assert_eq!(call.body["model"], "fixture-judge");
    assert!(
        call.body["messages"][1]["content"]
            .as_str()
            .is_some_and(|prompt| {
                prompt.contains("Was this answer grounded?")
                    && prompt.contains("The answer cites the supplied evidence.")
            })
    );
    answer(call);

    let persisted = timeout(REQUEST_LIMIT, async {
        loop {
            let row = sqlx::query_as::<_, (f64, String, String, String, String, String)>(
                r#"SELECT score, "scorerId", "traceId", "spanId", source, "projectId"
                   FROM public.scarlett_scorers
                   WHERE "traceId"=$1 AND "projectId"=$2"#,
            )
            .bind(TRACE)
            .bind(PROJECT)
            .fetch_optional(&fixture.pool)
            .await?;
            if let Some(row) = row {
                break Ok::<_, sqlx::Error>(row);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(
        persisted,
        (
            0.75,
            SCORER.to_owned(),
            TRACE.to_owned(),
            SPAN.to_owned(),
            "TEST".to_owned(),
            PROJECT.to_owned()
        )
    );
    let job_status = timeout(REQUEST_LIMIT, async {
        loop {
            let status = sqlx::query_scalar::<_, String>(
                "SELECT status FROM public.scarlett_trace_score_jobs WHERE trace_id = $1",
            )
            .bind(TRACE)
            .fetch_one(&fixture.pool)
            .await?;
            if status == "completed" {
                break Ok::<_, sqlx::Error>(status);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(job_status, "completed");
    let links: Value = sqlx::query_scalar(
        r#"SELECT links FROM public.scarlett_ai_spans
           WHERE "traceId"=$1 AND "spanId"=$2 AND project_id=$3::uuid"#,
    )
    .bind(TRACE)
    .bind(SPAN)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(links[0]["type"], "score");
    assert_eq!(links[0]["scorerId"], SCORER);

    let (status, body) = post(&router, request("missing-trace-scorer")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Scorer 'missing-trace-scorer' not found");
    Ok(())
}

#[tokio::test]
async fn mounted_trace_scoring_rejects_retired_scarlett_model_without_calling_endpoint()
-> TestResult {
    let fixture = fixture().await?;
    insert_fixture(&fixture.pool).await?;
    let mut gateway = Gateway::start().await?;
    let router = router_for(&fixture)
        .await?
        .layer(axum::Extension(LocalObservabilityForTest))
        .layer(axum::Extension(gateway.config.clone()));

    let (status, body) = post(&router, request(RETIRED_SCORER)).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["error"],
        "Scorer is not supported by the native trace scoring runtime"
    );
    assert!(gateway.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn mounted_trace_scoring_never_accepts_unconfigured_scorers() -> TestResult {
    let fixture = fixture().await?;
    insert_fixture(&fixture.pool).await?;
    let router = router_for(&fixture)
        .await?
        .layer(axum::Extension(LocalObservabilityForTest));
    let (status, body) = post(&router, request(SCORER)).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "Trace scorer runtime is unavailable");
    let (status, body) = post(&router, request("unknown-trace-scorer")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Scorer 'unknown-trace-scorer' not found");
    Ok(())
}

#[tokio::test]
async fn mounted_trace_scoring_rejects_invalid_requests_before_runtime_lookup() -> TestResult {
    let fixture = fixture().await?;
    insert_projects(&fixture.pool).await?;
    let router = router_for(&fixture)
        .await?
        .layer(axum::Extension(LocalObservabilityForTest));
    let (status, body) = post(&router, json!({"scorerName":"x","targets":[]})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request body");
    let too_many = json!({"scorerName":"x","targets":(0..=super::MAX_TARGETS).map(|_| json!({"traceId":"t"})).collect::<Vec<_>>()});
    let (status, body) = post(&router, too_many).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request body");
    let (status, body) = post(&router, json!({"scorerName":"x","targets":[{"traceId":1}]})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request body");
    let (status, body) = post(
        &router,
        json!({"scorerName":"x","targets":[{"traceId":" "}]}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Scorer 'x' not found");
    Ok(())
}

#[tokio::test]

async fn mounted_trace_scoring_requires_project_header_before_runtime_lookup() -> TestResult {
    let fixture = fixture().await?;
    insert_projects(&fixture.pool).await?;
    let router = router_for(&fixture)
        .await?
        .layer(axum::Extension(LocalObservabilityForTest));
    let (status, body) = post_with_project(&router, request(SCORER), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Select a project with X-Scarlett-Project.");
    assert_eq!(body["code"], "project_required");
    Ok(())
}

#[tokio::test]
async fn mounted_trace_scoring_isolates_shared_trace_by_project() -> TestResult {
    let fixture = fixture().await?;
    insert_fixture(&fixture.pool).await?;
    insert_span(
        &fixture.pool,
        OTHER_PROJECT,
        OTHER_SPAN,
        json!({"text":"The other project output must remain unchanged."}),
    )
    .await?;
    let mut gateway = Gateway::start().await?;
    let router = router_for(&fixture)
        .await?
        .layer(axum::Extension(LocalObservabilityForTest))
        .layer(axum::Extension(gateway.config.clone()));

    let (status, body) = post(&router, request(SCORER)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let call = gateway.next().await?;
    let prompt = call.body["messages"][1]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(prompt.contains("The answer cites the supplied evidence."));
    assert!(!prompt.contains("The other project output must remain unchanged."));
    answer(call);

    let persisted = timeout(REQUEST_LIMIT, async {
        loop {
            let row = sqlx::query_as::<_, (f64, String)>(
                r#"SELECT score, "projectId" FROM public.scarlett_scorers
                   WHERE "traceId"=$1 AND "spanId"=$2 AND "projectId"=$3"#,
            )
            .bind(TRACE)
            .bind(SPAN)
            .bind(PROJECT)
            .fetch_optional(&fixture.pool)
            .await?;
            if let Some(row) = row {
                break Ok::<_, sqlx::Error>(row);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(persisted, (0.75, PROJECT.to_owned()));
    assert!(gateway.calls.try_recv().is_err());

    let score_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM public.scarlett_scorers WHERE "traceId"=$1"#)
            .bind(TRACE)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(score_count, 1);
    let other_score_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM public.scarlett_scorers
           WHERE "traceId"=$1 AND "spanId"=$2 AND "projectId"=$3"#,
    )
    .bind(TRACE)
    .bind(OTHER_SPAN)
    .bind(OTHER_PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(other_score_count, 0);

    let links: Value = sqlx::query_scalar(
        r#"SELECT links FROM public.scarlett_ai_spans
           WHERE "traceId"=$1 AND "spanId"=$2 AND project_id=$3::uuid"#,
    )
    .bind(TRACE)
    .bind(SPAN)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(links[0]["type"], "score");
    assert_eq!(links[0]["scorerId"], SCORER);
    let other_links: Option<Value> = sqlx::query_scalar(
        r#"SELECT links FROM public.scarlett_ai_spans
           WHERE "traceId"=$1 AND "spanId"=$2 AND project_id=$3::uuid"#,
    )
    .bind(TRACE)
    .bind(OTHER_SPAN)
    .bind(OTHER_PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert!(other_links.is_none_or(|links| links == json!([])));
    Ok(())
}

#[tokio::test]

async fn trace_score_recovery_fails_only_expired_leases_without_rerunning() -> TestResult {
    use scarlett_runtime::pg::trace_score_jobs as jobs;

    let fixture = fixture().await?;
    for (id, lease_ms) in [("expired-job", -1_000), ("live-job", 60_000)] {
        sqlx::query(
            "INSERT INTO public.scarlett_trace_score_jobs
                (id, org_id, user_id, project_id, scorer_id, trace_id, span_id,
                 status, owner_id, lease_until)
             VALUES ($1, 'local', 'local', NULL, $2, $3, NULL, 'accepted', 'crashed-server',
                     now() + $4 * interval '1 millisecond')",
        )
        .bind(id)
        .bind(SCORER)
        .bind(TRACE)
        .bind(lease_ms)
        .execute(&fixture.pool)
        .await?;
    }

    assert_eq!(super::recover_interrupted(&fixture.pool).await?, 1);
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT id, status, failure FROM public.scarlett_trace_score_jobs ORDER BY id",
    )
    .fetch_all(&fixture.pool)
    .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "expired-job");
    assert_eq!(rows[0].1, "failed");
    assert!(
        rows[0]
            .2
            .as_deref()
            .is_some_and(|failure| failure.contains("was not rerun")),
        "{rows:?}"
    );
    assert_eq!(rows[1].0, "live-job");
    assert_eq!(rows[1].1, "accepted");
    assert_eq!(rows[1].2, None);
    assert_eq!(super::recover_interrupted(&fixture.pool).await?, 0);

    assert!(!jobs::mark_running(&fixture.pool, "live-job", "other-server").await?);
    assert!(jobs::mark_running(&fixture.pool, "live-job", "crashed-server").await?);
    assert!(!jobs::mark_running(&fixture.pool, "live-job", "crashed-server").await?);
    jobs::record_failed(
        &fixture.pool,
        "live-job",
        "crashed-server",
        "Trace lookup failed",
    )
    .await?;
    let failed: (String, Option<String>) = sqlx::query_as(
        "SELECT status, failure FROM public.scarlett_trace_score_jobs WHERE id = 'live-job'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(failed.0, "failed");
    assert_eq!(failed.1.as_deref(), Some("Trace lookup failed"));
    let scores: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_scorers")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(scores, 0);
    Ok(())
}
