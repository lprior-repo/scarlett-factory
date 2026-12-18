use super::*;
use crate::units::{
    factory_mastra_api_agent_generate::ProviderEndpointOverride,
    factory_mastra_api_builder::planning::Project,
};
use axum::{
    Extension, Json,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::Arc;
use tokio::{net::TcpListener, sync::Notify};
const BASE: &str = "/api/agent-builder/workflow-builder";
#[derive(Default)]
struct Gate {
    entered: Notify,
    release: Notify,
}
struct Context {
    root: tempfile::TempDir,
    base: String,
    server: tokio::task::JoinHandle<()>,
    gate: Arc<Gate>,
}
impl Drop for Context {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Context {
    async fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("src/mastra/workflows");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("existing.ts"),
            "export const existing = createWorkflow({ id: 'existing-flow' })",
        )?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let gate = Arc::new(Gate::default());
        let control = gate.clone();
        let provider = Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let gate = control.clone();
                async move { answer(body, gate).await }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, provider).await;
        });
        Ok(Self {
            root,
            base,
            server,
            gate,
        })
    }
    async fn router(&self, fx: &Fixture) -> TestResult<Router> {
        Ok(router_for(fx)
            .await?
            .layer(Extension(Project(self.root.path().into())))
            .layer(Extension(ProviderEndpointOverride {
                base: self.base.clone(),
                key: "loopback".into(),
            })))
    }
}
async fn answer(body: Value, gate: Arc<Gate>) -> Response {
    let input = body["input"].to_string();
    if body["stream"] == true {
        return super::workflowbuilder::answer(true, "editor", true);
    }
    let reply = if input.contains("Research Mastra workflow patterns")
        && input.contains("existing-flow")
    {
        json!({"documentation":{"workflowPatterns":["sleep"],"stepExamples":[],"bestPractices":[]},"webResources":[]})
    } else if input.contains("Plan an executable Mastra workflow") {
        let ask = input.contains("clarify-first") && !input.contains("two seconds");
        let questions = if ask {
            json!([{"id":"duration","question":"How long?","type":"text"}])
        } else {
            json!([])
        };
        json!({"tasks":[{"id":"wait","content":"Pause for two seconds","priority":"high","dependencies":[],"notes":"Use a sleep step"}],"questions":questions,"reasoning":"A pause is sufficient","planComplete":!ask,"message":"Confirm the delay"})
    } else if input.contains("Build a valid Mastra workflow definition")
        && input.contains("Pause for two seconds")
    {
        if input.contains("hold-model") {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        json!({"id":"approved-delay","inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":[{"type":"sleep","id":"pause","duration":2000}]})
    } else {
        return (StatusCode::BAD_REQUEST, "Unexpected workflow request").into_response();
    };
    Json(json!({"id":"response","status":"completed","output":[{"id":"message","type":"message","role":"assistant","content":[{"type":"output_text","text":reply.to_string()}]}],"usage":{"input_tokens":6,"output_tokens":8,"total_tokens":14}})).into_response()
}
fn start(description: &str) -> Value {
    json!({"inputData":{"action":"create","workflowName":"approved-delay","description":description},"requestContext":{"controller":{"session":{"modelId":"openai/gpt-4o-mini"}}}})
}
fn frames(bytes: &Bytes) -> TestResult<Vec<Value>> {
    Ok(std::str::from_utf8(bytes)?
        .split('\u{1e}')
        .filter(|s| !s.is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}
async fn stream(router: &Router, route: &str, id: &str, body: Value) -> TestResult<Vec<Value>> {
    let (status, _, bytes) = raw(
        router,
        Method::POST,
        &format!("{BASE}/{route}?runId={id}"),
        Some(body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{route}: {bytes:?}");
    frames(&bytes)
}
async fn post_run(router: &Router, route: &str, id: &str, body: Value) -> TestResult<Value> {
    let (status, result) = send(
        router,
        Method::POST,
        &format!("{BASE}/{route}?runId={id}"),
        Some(body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{route}: {result}");
    Ok(result)
}
async fn saved(router: &Router) -> TestResult {
    let (status, workflow) =
        send(router, Method::GET, "/api/workflows/approved-delay", None).await?;
    assert_eq!(status, StatusCode::OK, "{workflow}");
    assert!(workflow.to_string().contains("pause"), "{workflow}");
    Ok(())
}
#[tokio::test]
async fn clarification_then_approval_survives_remount_and_replays_both_formats() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let (_, info) = send(&router, Method::GET, BASE, None).await?;
    assert_eq!(info["steps"]["task-execution"]["canSuspend"], true);
    let events = stream(&router, "stream", "ask", start("clarify-first")).await?;
    assert_eq!(events[0]["type"], "workflow-start");
    assert_eq!(
        events[2]["payload"]["output"]["questions"][0]["id"], "duration",
        "{events:?}"
    );
    let router = ctx.router(&fx).await?;
    assert_eq!(stream(&router, "observe", "ask", json!({})).await?, events);
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume-async?runId=ask"),
        Some(json!({"resumeData":{"approved":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume-async?runId=ask"),
        Some(json!({"step":"task-approval","resumeData":{"answers":{"duration":"two seconds"}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let approval = post_run(
        &router,
        "resume-async",
        "ask",
        json!({"resumeData":{"answers":{"duration":"two seconds"}}}),
    )
    .await?;
    assert_eq!(approval["status"], "suspended", "{approval}");
    assert_eq!(
        approval["steps"]["planning-and-approval"]["suspendPayload"]["taskList"][0]["id"],
        "wait"
    );
    let done = stream(
        &router,
        "resume-stream",
        "ask",
        json!({"step":"planning-and-approval","resumeData":{"approved":true}}),
    )
    .await?;
    let finish = done.last().ok_or("missing completion")?;
    assert_eq!(finish["type"], "workflow-finish");
    assert_eq!(
        finish["payload"]["finalWorkflowResult"]["workflowId"], "approved-delay",
        "{done:?}"
    );
    let legacy = stream(&router, "observe-stream-legacy", "ask", json!({})).await?;
    assert_eq!(legacy[0]["type"], "start");
    assert_eq!(legacy.last().unwrap()["type"], "finish");
    assert!(
        legacy.iter().any(|e| e["type"] == "step-result"
            && e["payload"]["output"]["workflowId"] == "approved-delay")
    );
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume-async?runId=ask"),
        Some(json!({"resumeData":{"approved":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    saved(&ctx.router(&fx).await?).await
}
#[tokio::test]
async fn no_wait_returns_while_provider_is_blocked_and_observer_follows_the_run() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let events = stream(&router, "stream-legacy", "held", start("hold-model")).await?;
    assert_eq!(events[0]["type"], "start");
    assert_eq!(events[2]["payload"]["status"], "suspended", "{events:?}");
    let id = timeout(
        Duration::from_secs(3),
        post_run(
            &router,
            "resume-no-wait",
            "held",
            json!({"resumeData":{"approved":true}}),
        ),
    )
    .await??;
    assert_eq!(id, json!({"runId":"held"}));
    timeout(Duration::from_secs(3), ctx.gate.entered.notified()).await?;
    let (status, run) = send(&router, Method::GET, &format!("{BASE}/runs/held"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(run["status"], "running");
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("{BASE}/observe?runId=held"))
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let response = timeout(Duration::from_secs(2), router.clone().oneshot(request)).await??;
    let mut body = response.into_body().into_data_stream();
    use futures_util::StreamExt;
    let first = timeout(Duration::from_secs(2), body.next())
        .await?
        .ok_or("missing early frame")??;
    assert_eq!(frames(&first)?[0]["type"], "workflow-start");
    ctx.gate.release.notify_one();
    let bytes = timeout(Duration::from_secs(5), body.next())
        .await?
        .ok_or("missing observer completion")??;
    assert_eq!(
        frames(&bytes)?.last().unwrap()["payload"]["workflowStatus"],
        "success",
        "{bytes:?}"
    );
    saved(&router).await
}
#[tokio::test]
async fn existing_run_start_and_resume_acknowledge_and_reject_foreign_ownership() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    post_run(
        &router,
        "create-run",
        "other",
        json!({"resourceId":"someone-else"}),
    )
    .await?;
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/start?runId=other"),
        Some(start("foreign")),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    post_run(&router, "create-run", "own", json!({})).await?;
    let result = post_run(&router, "start", "own", start("wait")).await?;
    assert_eq!(result["message"], "Workflow run started");
    let observed = stream(&router, "observe", "own", json!({})).await?;
    assert_eq!(
        observed[2]["payload"]["status"], "suspended",
        "{observed:?}"
    );
    let result = post_run(
        &router,
        "resume",
        "own",
        json!({"resumeData":{"approved":true}}),
    )
    .await?;
    assert_eq!(result["message"], "Workflow run resumed");
    let observed = stream(&router, "observe", "own", json!({})).await?;
    assert_eq!(
        observed.last().unwrap()["payload"]["workflowStatus"],
        "success",
        "{observed:?}"
    );
    saved(&router).await
}
#[tokio::test]
async fn configured_editor_stream_and_async_planning_use_provider() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let result = post_run(&router, "start-async", "draft", start("simple wait")).await?;
    assert_eq!(result["status"], "suspended", "{result}");
    let (_, settings) = send(
        &router,
        Method::GET,
        "/api/editor/workflow-builder/settings",
        None,
    )
    .await?;
    assert_eq!(settings["enabled"], true);
    let (status, _, body) = raw(
        &router,
        Method::POST,
        "/api/editor/workflow-builder/stream",
        Some(json!({"messages":"Show my workflow","model":"openai/gpt-4o-mini","activeTools":[]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert!(
        String::from_utf8_lossy(&body).contains("Saved."),
        "{body:?}"
    );
    Ok(())
}
