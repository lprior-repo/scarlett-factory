use super::*;
use crate::units::{agent_generate::ProviderEndpointOverride, builder::planning::Project};
use axum::{
    Extension, Json,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};
use tokio::{net::TcpListener, sync::Notify};
const BASE: &str = "/api/agent-builder/workflow-builder";

#[tokio::test]
async fn workflow_resume_routes_continue_only_the_owned_suspension_once() -> TestResult {
    for route in ["resume", "resume-async", "resume-no-wait", "resume-stream"] {
        let fx = fixture().await?;
        let ctx = Context::new().await?;
        let router = ctx.router(&fx).await?;
        let id = "continue-plan";
        let initial = stream(&router, "stream", id, start("simple wait")).await?;
        assert_eq!(initial[2]["payload"]["status"], "suspended");
        let path = format!("/api/workflows/workflow-builder/{route}?runId={id}");
        let body = json!({"step":"task-approval","resumeData":{"approved":true}});
        let other = "5aa00000-0000-4000-8000-000000000002";
        seed_mcp_project(&fx, "local", other).await?;
        let foreign = raw_project(&router, Method::POST, &path, Some(other), Some(body.clone())).await?;
        assert_eq!(foreign.0, StatusCode::NOT_FOUND);
        let wrong = json!({"step":"workflow-discovery","resumeData":{"approved":true}});
        let (status, issue) = send(&router, Method::POST, &path, Some(wrong)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(issue["error"], "Invalid resume step");
        let resume = || raw(&router, Method::POST, &path, Some(body.clone()));
        let (first, second) = tokio::join!(resume(), resume());
        let (first, second) = (first?, second?);
        let (accepted, refused) = if first.0 == StatusCode::OK { (first, second) } else { (second, first) };
        assert_eq!(accepted.0, StatusCode::OK, "{route}: {:?}", accepted.2);
        assert_eq!(refused.0, StatusCode::CONFLICT);
        if route == "resume-stream" {
            let events = frames(&accepted.2)?;
            assert_eq!(events.last().ok_or("missing finish")?["type"], "workflow-finish");
        } else {
            let result: Value = serde_json::from_slice(&accepted.2)?;
            match route {
                "resume" => assert_eq!(result["message"], "Workflow run resumed"),
                "resume-no-wait" => assert_eq!(result["runId"], id),
                _ => assert_eq!(result["result"]["workflowId"], "approved-delay"),
            }
        }
        stream(&router, "observe", id, json!({})).await?;
        saved(&router).await?;
        assert_eq!(resume().await?.0, StatusCode::CONFLICT);
        let requests = ctx.requests.lock().map_err(|_| "provider log poisoned")?;
        assert_eq!(requests.iter().filter(|request| request["input"].to_string()
            .contains("Build the approved tasks as one complete native Scarlett workflow definition")).count(), 1);
    }
    Ok(())
}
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
    requests: Arc<Mutex<Vec<Value>>>,
}
impl Drop for Context {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Context {
    async fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("src/scarlett/workflows");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("existing.ts"),
            "export const existing = createWorkflow({ id: 'existing-flow' })",
        )?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let gate = Arc::new(Gate::default());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let control = gate.clone();
        let captured = requests.clone();
        let provider = Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let gate = control.clone();
                let requests = captured.clone();
                async move {
                    requests.lock().unwrap().push(body.clone());
                    answer(body, gate).await
                }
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
            requests,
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
    let reply = if input.contains("Research native Scarlett workflow patterns") {
        json!({"documentation":{"workflowPatterns":["sleep"],"stepExamples":[],"bestPractices":[]},"webResources":[]})
    } else if input.contains("Plan a native Scarlett workflow as steps") {
        if input.contains("hold-planning") {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        let ask = input.contains("clarify-first") && !input.contains("two seconds");
        let complete_empty = input.contains("complete-empty");
        let no_question_empty = input.contains("no-question-empty");
        let questions = if ask && !no_question_empty {
            json!([{"id":"duration","question":"How long?","type":"text"}])
        } else {
            json!([])
        };
        let tasks = if ask || complete_empty || no_question_empty {
            json!([])
        } else {
            json!([{"id":"wait","content":"Pause for two seconds","priority":"high","dependencies":[],"notes":"Use a sleep step"}])
        };
        let plan_complete = !ask && !no_question_empty;
        json!({"tasks":tasks,"questions":questions,"reasoning":"A pause is sufficient","planComplete":plan_complete,"message":"Confirm the delay"})
    } else if input
        .contains("Build the approved tasks as one complete native Scarlett workflow definition")
        && input.contains("Pause for two seconds")
    {
        if input.contains("hold-model") {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        json!({"id":"model-generated-delay","inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":[{"type":"sleep","id":"pause","duration":2000}]})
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
async fn observed_events(
    router: &Router,
    route: &str,
    id: &str,
    query: &str,
) -> TestResult<Vec<Value>> {
    let (status, _, bytes) = raw(
        router,
        Method::POST,
        &format!("{BASE}/{route}?runId={id}&{query}"),
        Some(json!({})),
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
async fn finished(router: &Router, action: &str, id: &str, body: Value) -> TestResult<Value> {
    if action == "start" {
        post_run(router, "create-run", id, json!({})).await?;
    }
    post_run(router, action, id, body).await?;
    stream(router, "observe", id, json!({})).await?;
    let (status, run) = send(router, Method::GET, &format!("{BASE}/runs/{id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{run}");
    Ok(run)
}
async fn saved(router: &Router) -> TestResult {
    let (status, workflow) =
        send(router, Method::GET, "/api/workflows/approved-delay", None).await?;
    assert_eq!(status, StatusCode::OK, "{workflow}");
    assert_eq!(workflow["name"], "approved-delay", "{workflow}");
    assert_eq!(workflow["stepGraph"][0]["id"], "pause", "{workflow}");
    let (status, impostor) = send(
        router,
        Method::GET,
        "/api/workflows/model-generated-delay",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{impostor}");
    Ok(())
}
#[tokio::test]
async fn legacy_stream_returns_the_older_event_contract() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let events = stream(
        &router,
        "stream-legacy",
        "legacy-stream",
        start("simple wait"),
    )
    .await?;
    assert_eq!(
        events.first().ok_or("missing legacy start")?["type"],
        "start"
    );
    assert!(events.iter().any(|event| event["type"] == "step-start"));
    assert_eq!(
        events.last().ok_or("missing legacy step finish")?["type"],
        "step-finish"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event["type"].as_str(), Some("workflow-start" | "finish")))
    );
    post_run(
        &router,
        "resume",
        "legacy-stream",
        json!({"resumeData":{"approved":true}}),
    )
    .await?;
    let resumed = stream(&router, "observe-stream-legacy", "legacy-stream", json!({})).await?;
    assert_eq!(
        resumed.last().ok_or("missing legacy finish")?["type"],
        "finish"
    );
    Ok(())
}

#[tokio::test]
async fn clarification_then_approval_survives_remount_and_replays_observed_events() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let (_, info) = send(&router, Method::GET, BASE, None).await?;
    assert_eq!(
        info["steps"]["task-execution"],
        json!({"id":"task-execution"})
    );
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
        &format!("{BASE}/resume?runId=ask"),
        Some(json!({"resumeData":{"approved":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume?runId=ask"),
        Some(json!({"step":"task-approval","resumeData":{"answers":{"duration":"two seconds"}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let approval = finished(
        &router,
        "resume",
        "ask",
        json!({"resumeData":{"answers":{"duration":"two seconds"}}}),
    )
    .await?;
    assert_eq!(approval["status"], "suspended", "{approval}");
    assert_eq!(
        approval["steps"]["planning-and-approval"]["suspendPayload"]["taskList"][0]["id"],
        "wait"
    );
    post_run(
        &router,
        "resume",
        "ask",
        json!({"step":"planning-and-approval","resumeData":{"approved":true}}),
    )
    .await?;
    let done = stream(&router, "observe", "ask", json!({})).await?;
    let finish = done.last().ok_or("missing completion")?;
    assert_eq!(finish["type"], "workflow-finish");
    assert_eq!(finish["payload"]["workflowStatus"], "success", "{done:?}");
    assert_eq!(
        finish["payload"]["finalWorkflowResult"]["workflowId"], "approved-delay",
        "{done:?}"
    );
    let (status, impostor) = send(
        &router,
        Method::GET,
        "/api/workflows/model-generated-delay",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{impostor}");
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume?runId=ask"),
        Some(json!({"resumeData":{"approved":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    saved(&ctx.router(&fx).await?).await
}
#[tokio::test]
async fn editing_conflicts_with_concurrent_definition_changes_without_overwriting_them()
-> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let original = json!({
        "id":"existing-flow",
        "description":"Original",
        "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "graph":[{"type":"sleep","id":"original-pause","duration":1}]
    });
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(original),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let input = json!({"inputData":{"action":"edit","workflowName":"existing-flow","description":"Change it"},"requestContext":{"controller":{"session":{"modelId":"openai/gpt-4o-mini"}}}});
    let events = stream(&router, "stream", "concurrent-edit", input).await?;
    assert!(
        events.iter().any(|event| {
            event["type"] == "workflow-step-result"
                && event["payload"]["stepName"] == "planning-and-approval"
                && event["payload"]["status"] == "suspended"
        }),
        "{events:?}"
    );

    let competing = json!({
        "id":"existing-flow",
        "description":"Concurrent update",
        "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "graph":[{"type":"sleep","id":"concurrent-pause","duration":3}]
    });
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(competing),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    post_run(
        &router,
        "resume",
        "concurrent-edit",
        json!({"resumeData":{"approved":true}}),
    )
    .await?;
    let observed = stream(&router, "observe", "concurrent-edit", json!({})).await?;
    let finish = observed.last().ok_or("missing completion")?;
    assert_eq!(
        finish["payload"]["workflowStatus"], "failed",
        "{observed:?}"
    );
    assert_eq!(
        finish["payload"]["metadata"]["error"],
        json!({
            "name":"WorkflowBuilderError",
            "message":"workflow-builder generated definition is invalid: workflow changed since planning"
        }),
        "{observed:?}"
    );
    let (status, saved) = send(&router, Method::GET, "/api/workflows/existing-flow", None).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["name"], "existing-flow", "{saved}");
    assert_eq!(saved["stepGraph"][0]["id"], "concurrent-pause", "{saved}");
    Ok(())
}

#[tokio::test]
async fn no_wait_returns_while_provider_is_blocked_and_observer_follows_the_run() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let events = stream(&router, "stream", "held", start("hold-model")).await?;
    assert_eq!(events[0]["type"], "workflow-start");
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
    assert_eq!(id["runId"], "held");
    timeout(Duration::from_secs(3), ctx.gate.entered.notified()).await?;
    let (status, run) = send(&router, Method::GET, &format!("{BASE}/runs/held"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(run["status"], "running");
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(format!("{BASE}/observe?runId=held&offset=3"))
        .header(super::super::observability_scope::PROJECT_HEADER, V1_PROJECT)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .body(Body::empty())?;
    let response = timeout(Duration::from_secs(2), router.clone().oneshot(request)).await??;
    let mut body = response.into_body().into_data_stream();
    use futures_util::StreamExt;
    let first = timeout(Duration::from_secs(2), body.next())
        .await?
        .ok_or("missing early frame")??;
    let early = frames(&first)?;
    assert!(early.is_empty(), "{early:?}");
    ctx.gate.release.notify_one();
    let bytes = timeout(Duration::from_secs(5), body.next())
        .await?
        .ok_or("missing observer completion")??;
    let completion = frames(&bytes)?;
    assert_eq!(
        completion.last().unwrap()["payload"]["workflowStatus"],
        "success",
        "{completion:?}"
    );
    assert!(
        completion
            .iter()
            .all(|event| event["type"] == "workflow-finish"),
        "{completion:?}"
    );
    saved(&router).await
}
#[tokio::test]
async fn async_routes_return_final_results_after_provider_completion() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;

    let worker = tokio::spawn({
        let router = router.clone();
        async move {
            post_run(&router, "start-async", "async-start", start("hold-planning"))
                .await
                .map_err(|error| error.to_string())
        }
    });
    timeout(Duration::from_secs(3), ctx.gate.entered.notified()).await?;
    assert!(!worker.is_finished());
    ctx.gate.release.notify_one();
    let started = timeout(Duration::from_secs(5), worker).await???;
    assert_eq!(started["status"], "suspended");
    assert_eq!(started["steps"]["planning-and-approval"]["status"], "suspended");

    let events = stream(&router, "stream", "async-resume", start("hold-model")).await?;
    assert!(events.iter().any(|event| event["payload"]["status"] == "suspended"), "{events:?}");
    let worker = tokio::spawn({
        let router = router.clone();
        async move {
            post_run(
                &router,
                "resume-async",
                "async-resume",
                json!({"resumeData":{"approved":true}}),
            )
            .await
            .map_err(|error| error.to_string())
        }
    });
    timeout(Duration::from_secs(3), ctx.gate.entered.notified()).await?;
    assert!(!worker.is_finished());
    ctx.gate.release.notify_one();
    let resumed = timeout(Duration::from_secs(5), worker).await???;
    assert_eq!(resumed["status"], "success");
    assert_eq!(resumed["result"]["workflowId"], "approved-delay");
    let mut request = start("wait");
    request["inputData"]["workflowName"] = json!("generated-run-delay");
    let (status, generated) = send(
        &router,
        Method::POST,
        &format!("{BASE}/start-async"),
        Some(request),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    assert_eq!(generated["status"], "suspended");
    assert!(generated["runId"].as_str().is_some_and(|id| !id.is_empty()));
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
    assert!(observed.iter().any(|event| event["payload"]["status"] == "suspended"), "{observed:?}");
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
    assert_eq!(
        observed_events(&router, "observe", "own", "offset=2").await?,
        observed[2..]
    );
    assert_eq!(
        observed_events(&router, "observe", "own", "offset=999").await?,
        Vec::<Value>::new()
    );
    let legacy = observed_events(&router, "observe-stream-legacy", "own", "offset=1").await?;
    assert_eq!(legacy[0]["type"], "step-start");
    assert_eq!(legacy.last().unwrap()["type"], "finish");
    for query in ["offset=-1", "offset=nope", "offset=1&offset=2"] {
        let (status, _) = send(
            &router,
            Method::POST,
            &format!("{BASE}/observe?runId=own&{query}"),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    saved(&router).await
}
#[tokio::test]
async fn empty_task_clarification_survives_remount_and_uses_supplied_answer() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let events = stream(
        &router,
        "stream",
        "clarification-only",
        start("clarify-first"),
    )
    .await?;
    assert_eq!(events[0]["type"], "workflow-start");
    assert_eq!(
        events[2]["payload"]["output"]["questions"][0]["id"], "duration",
        "{events:?}"
    );
    assert_eq!(
        events[2]["payload"]["output"]["currentPlan"]["tasks"],
        json!([]),
        "{events:?}"
    );

    let router = ctx.router(&fx).await?;
    assert_eq!(
        stream(&router, "observe", "clarification-only", json!({})).await?,
        events
    );
    let approval = finished(
        &router,
        "resume",
        "clarification-only",
        json!({"resumeData":{"answers":{"duration":"two seconds"}}}),
    )
    .await?;
    assert_eq!(approval["status"], "suspended", "{approval}");
    assert_eq!(
        approval["steps"]["planning-and-approval"]["suspendPayload"]["taskList"][0]["id"],
        "wait"
    );
    let request_count = ctx.requests.lock().unwrap().len();
    assert_eq!(
        request_count, 3,
        "clarification restart should replan without building before approval"
    );
    Ok(())
}

#[tokio::test]
async fn invalid_empty_task_plans_fail_with_empty_plan_error() -> TestResult {
    for (run_id, description) in [
        ("complete-empty-plan", "complete-empty"),
        ("questionless-empty-plan", "no-question-empty"),
    ] {
        let fx = fixture().await?;
        let ctx = Context::new().await?;
        let router = ctx.router(&fx).await?;
        let events = stream(&router, "stream", run_id, start(description)).await?;
        let finish = events.last().ok_or("missing workflow finish")?;
        assert_eq!(finish["type"], "workflow-finish", "{events:?}");
        assert_eq!(finish["payload"]["workflowStatus"], "failed", "{events:?}");
        assert_eq!(
            finish["payload"]["metadata"]["error"]["message"], "workflow-builder plan is empty",
            "{events:?}"
        );
        assert_eq!(
            ctx.requests.lock().unwrap().len(),
            2,
            "empty plan must be rejected before build generation"
        );
    }
    Ok(())
}

#[tokio::test]
async fn native_planning_prompts_preserve_grounded_json_contracts() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;

    let approval = finished(&router, "start", "native-prompts", start("simple wait")).await?;
    assert_eq!(approval["status"], "suspended", "{approval}");
    assert_eq!(
        approval["steps"]["planning-and-approval"]["suspendPayload"]["taskList"][0]["id"], "wait",
        "{approval}"
    );
    let completed = finished(
        &router,
        "resume",
        "native-prompts",
        json!({"resumeData":{"approved":true}}),
    )
    .await?;
    assert_eq!(completed["status"], "success", "{completed}");
    assert_eq!(completed["result"]["workflowId"], "approved-delay");
    saved(&router).await?;

    let requests = ctx.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        3,
        "one research, planning, and build request"
    );
    let prompts: Vec<&str> = requests
        .iter()
        .map(|request| {
            request["input"]
                .as_array()
                .and_then(|input| input.iter().find(|item| item["role"] == "user"))
                .and_then(|item| item["content"].as_array())
                .and_then(|parts| parts.first())
                .and_then(|part| part["text"].as_str())
                .ok_or("missing structured workflow prompt")
        })
        .collect::<Result<_, _>>()?;
    let schemas: Vec<Value> = requests
        .iter()
        .map(|request| {
            let instructions = request["input"]
                .as_array()
                .and_then(|input| input.iter().find(|item| item["role"] == "system"))
                .and_then(|item| item["content"].as_str())
                .ok_or("missing structured response schema")?;
            let (_, schema) = instructions
                .split_once('\n')
                .ok_or("missing schema after response instruction")?;
            serde_json::from_str::<Value>(schema).map_err(Into::into)
        })
        .collect::<Result<_, Box<dyn std::error::Error>>>()?;

    assert!(prompts[0].contains("Research native Scarlett workflow patterns"));
    assert!(prompts[0].contains("No web sources are supplied"));
    assert!(prompts[0].contains("Project discovery is source evidence"));
    assert!(!prompts[0].contains("Research Scarlett workflow patterns"));
    assert!(prompts[1].contains("Plan a native Scarlett workflow as steps"));
    assert!(prompts[1].contains("not runtime catalogs"));
    assert!(!prompts[1].contains("Plan an executable Scarlett workflow"));
    assert!(prompts[2].contains("complete native Scarlett workflow definition"));
    assert!(prompts[2].contains("Only the saved graph executes"));
    assert!(!prompts[2].contains("Build a valid Scarlett workflow definition"));

    assert_eq!(schemas[0]["type"], "object");
    assert_eq!(
        schemas[0]["required"],
        json!(["documentation", "webResources"])
    );
    assert_eq!(
        schemas[0]["properties"]["documentation"]["required"],
        json!(["workflowPatterns", "stepExamples", "bestPractices"])
    );
    assert_eq!(
        schemas[1]["required"],
        json!(["tasks", "questions", "reasoning", "planComplete", "message"])
    );
    assert_eq!(
        schemas[1]["properties"]["tasks"]["items"]["required"],
        json!(["id", "content", "priority", "dependencies", "notes"])
    );
    assert_eq!(
        schemas[1]["properties"]["questions"]["items"]["required"],
        json!(["id", "question", "type"])
    );
    assert_eq!(schemas[2]["type"], "object");
    assert_eq!(
        schemas[2]["required"],
        json!(["id", "inputSchema", "outputSchema", "graph"])
    );
    Ok(())
}

#[tokio::test]
async fn action_guards_reject_invalid_ids_states_and_resume_steps() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    for route in ["stream", "resume-async", "observe-stream-legacy"] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("{BASE}/{route}"),
            Some(json!({"inputData":{},"resumeData":{}})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {body}");
    }
    let (status, _) = send(
        &router,
        Method::POST,
        &format!("{BASE}/observe?runId=unknown"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    post_run(&router, "create-run", "running", json!({})).await?;
    let worker = tokio::spawn({
        let router = router.clone();
        async move {
            post_run(&router, "start", "running", start("hold-planning"))
                .await
                .map_err(|e| Box::<dyn std::error::Error + Send + Sync>::from(format!("{e}")))
        }
    });
    timeout(Duration::from_secs(3), ctx.gate.entered.notified()).await?;
    for route in ["stream", "resume-async"] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("{BASE}/{route}?runId=running"),
            Some(if route == "stream" {
                start("simple wait")
            } else {
                json!({"resumeData":{"approved":true}})
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {body}");
    }
    ctx.gate.release.notify_one();
    timeout(Duration::from_secs(5), worker)
        .await??
        .map_err(|error| error.to_string())?;

    post_run(&router, "create-run", "invalid-step", json!({})).await?;
    post_run(&router, "start", "invalid-step", start("simple wait")).await?;
    stream(&router, "observe", "invalid-step", json!({})).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume?runId=invalid-step"),
        Some(json!({"step":"not-a-step","resumeData":{"approved":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "Invalid resume step");

    post_run(&router, "create-run", "resume-live", json!({})).await?;
    post_run(&router, "start", "resume-live", start("simple wait")).await?;
    stream(&router, "observe", "resume-live", json!({})).await?;
    let events = stream(
        &router,
        "resume-stream",
        "resume-live",
        json!({"resumeData":{"approved":true}}),
    )
    .await?;
    assert_eq!(
        events.last().ok_or("missing finish")?["type"],
        "workflow-finish"
    );
    let (status, body) = send(
        &router,
        Method::POST,
        &format!("{BASE}/resume-stream?runId=resume-live"),
        Some(json!({"resumeData":{"approved":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    post_run(&router, "create-run", "legacy", json!({})).await?;
    post_run(&router, "start", "legacy", start("simple wait")).await?;
    stream(&router, "observe", "legacy", json!({})).await?;
    let legacy = observed_events(&router, "observe-stream-legacy", "legacy", "").await?;
    assert_eq!(
        legacy.first().ok_or("missing legacy start")?["type"],
        "start"
    );
    assert!(legacy.iter().any(|event| event["type"] == "step-start"));
    assert_eq!(
        legacy.last().ok_or("missing legacy finish")?["type"],
        "finish"
    );
    post_run(
        &router,
        "resume",
        "legacy",
        json!({"resumeData":{"approved":true}}),
    )
    .await?;
    stream(&router, "observe", "legacy", json!({})).await?;

    let (status, body) = send(
        &router,
        Method::POST,
        &format!("{BASE}/stream?runId=legacy"),
        Some(start("simple wait")),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    Ok(())
}

#[tokio::test]
async fn configured_editor_stream_and_async_planning_use_provider() -> TestResult {
    let fx = fixture().await?;
    let ctx = Context::new().await?;
    let router = ctx.router(&fx).await?;
    let result = finished(&router, "start", "draft", start("simple wait")).await?;
    assert_eq!(result["status"], "suspended", "{result}");
    let (status, settings) = send(
        &router,
        Method::GET,
        "/api/editor/workflow-builder/settings",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["enabled"], true);
    for (method, path) in [
        (Method::GET, "/api/editor/workflow-builder/settings"),
        (Method::POST, "/api/editor/workflow-builder/stream"),
    ] {
        let (status, _, _) = raw_project(&router, method, path, None, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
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
    let requests = ctx.requests.lock().map_err(|_| "provider log poisoned")?;
    assert!(requests.iter().any(|request| {
        request["stream"] == true
            && request["model"] == "gpt-4o-mini"
            && request["input"].to_string().contains("Show my workflow")
    }));
    Ok(())
}
