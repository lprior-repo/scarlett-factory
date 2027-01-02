use super::*;
use axum::{Json, Router, body::to_bytes, http::header::CONTENT_TYPE, routing::post};
use scarlett_runtime::turn::controller_turn::WaitAnswer;
use std::time::Instant;
use tokio::{
    net::TcpListener,
    sync::{Mutex, Notify},
    time::{Duration, timeout},
};

const CALL: &str = "restart-call";
const RUN: &str = "restart-run";
const SESSION: &str = "controller-restart";
const RESOURCE: &str = "local";
const PLAN: &str = "# Original saved plan\n";

#[derive(Clone, Copy)]
enum Scenario {
    Question,
    SavedQuestion,
    Plan(bool),
    Tool(bool),
    Revoked,
    Aborted,
    LostAccess,
    Board,
    Interrupted,
}

impl Scenario {
    fn tool(self) -> (&'static str, Value) {
        match self {
            Self::Plan(_) => (
                "submit_plan",
                json!({"path":".artifacts/plans/original.md","openDecisions":[]}),
            ),
            Self::Tool(_) | Self::Revoked | Self::Interrupted => (
                "factory_write_plan",
                json!({"name":"effect","content":"exactly once"}),
            ),
            _ => ("ask_user", json!({"question":"Which option?"})),
        }
    }

    fn answer(self) -> (&'static str, Value) {
        match self {
            Self::Tool(approved) => (
                "tool-approval",
                json!({"toolCallId":CALL,"approved":approved}),
            ),
            Self::Revoked | Self::Interrupted => {
                ("tool-approval", json!({"toolCallId":CALL,"approved":true}))
            }
            Self::Plan(approved) => (
                "tool-suspension",
                json!({"toolCallId":CALL,"runId":RUN,"resumeData":{
                    "action":if approved { "approved" } else { "rejected" },"feedback":"review note"
                }}),
            ),
            _ => (
                "tool-suspension",
                json!({"toolCallId":CALL,"runId":RUN,"resumeData":"second option"}),
            ),
        }
    }
}

fn test_registry() -> super::super::super::lifecycle::Registry {
    let (sender, receiver) = tokio::sync::watch::channel(false);
    super::super::super::lifecycle::Registry::with_shutdown_sender(receiver, sender)
}

async fn response(
    registry: &super::super::super::lifecycle::Registry,
    runtime: &TurnRuntime,
    storage: &ProjectReads,
    route: &str,
    body: &Value,
    thread: Option<&str>,
) -> RoleTestResult<(axum::http::StatusCode, Value)> {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(CONTENT_TYPE, "application/json".parse()?);
    if let Some(thread) = thread {
        headers.insert("x-scarlett-thread", thread.parse()?);
    }
    let bytes = serde_json::to_vec(body)?;
    let reply = super::super::super::approval::handle(
        Some(runtime),
        registry,
        storage,
        "code",
        SESSION,
        route,
        Some(&bytes),
        &headers,
        None,
        None,
    )
    .await;
    Ok((
        reply.status(),
        serde_json::from_slice(&to_bytes(reply.into_body(), 4096).await?)?,
    ))
}

async fn subscribe(
    registry: &super::super::super::lifecycle::Registry,
    storage: &ProjectReads,
) -> RoleTestResult<scarlett_runtime::stream::session_sse::SessionSseSubscription> {
    let events = registry
        .open_stream(storage, SESSION)
        .await?
        .ok_or("controller events missing")?;
    Ok(events.subscribe(
        scarlett_runtime::stream::session_sse::SseView::Full,
        Instant::now(),
    )?)
}

async fn wait_for_event(
    subscription: &mut scarlett_runtime::stream::session_sse::SessionSseSubscription,
    matches: impl Fn(&Value) -> bool,
) -> RoleTestResult {
    timeout(Duration::from_secs(30), async {
        while let Some(frame) =
            std::future::poll_fn(|cx| subscription.poll_frame(Instant::now(), cx)).await
        {
            let line = frame.as_str().strip_prefix("data: ");
            let event = line.and_then(|line| serde_json::from_str::<Value>(line.trim_end()).ok());
            if event.as_ref().is_some_and(&matches) {
                return Ok(());
            }
        }
        Err("controller stream ended before expected event")
    })
    .await??;
    Ok(())
}

async fn wait_until_parked(
    registry: &super::super::super::lifecycle::Registry,
    storage: &ProjectReads,
) -> RoleTestResult {
    wait_for_event(&mut subscribe(registry, storage).await?, |event| {
        event["toolCallId"] == CALL
            && matches!(
                event["type"].as_str(),
                Some("tool_suspended" | "tool_approval_required")
            )
    })
    .await
}

async fn wait_for_request(
    requests: &Mutex<Vec<Value>>,
    notify: &Notify,
    count: usize,
) -> RoleTestResult {
    timeout(Duration::from_secs(30), async {
        loop {
            let notified = notify.notified();
            if requests.lock().await.len() >= count {
                break;
            }
            notified.await;
        }
    })
    .await?;
    Ok(())
}

#[cfg(target_os = "linux")]
async fn exercise(scenario: Scenario) -> RoleTestResult {
    use super::super::super::{lifecycle::ensure_thread, pending};
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&database.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    ensure_thread(&storage.pool, SESSION, RESOURCE, "").await?;
    sqlx::query("UPDATE scarlett_threads SET metadata=$2 WHERE id=$1")
        .bind(SESSION).bind(json!({"factorySessionId":SESSION,"permissionRules":{"tools":{"factory_write_plan":"ask"}}}))
        .execute(&storage.pool).await?;

    let workspace = tempfile::tempdir()?;
    let scratch = tempfile::tempdir()?;
    let plans = workspace.path().join(".artifacts/plans");
    std::fs::create_dir_all(&plans)?;
    std::fs::write(plans.join("original.md"), PLAN)?;
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let notify = Arc::new(Notify::new());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let (name, args) = scenario.tool();
    let first_chunk = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":CALL,"type":"function","function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]});
    let second_chunk = json!({"choices":[{"delta":{"content":"The same turn continued."},"finish_reason":"stop"}]});
    let (observed, delivered) = (Arc::clone(&requests), Arc::clone(&notify));
    let block_after_effect = matches!(scenario, Scenario::Interrupted);
    let provider = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let (observed, delivered) = (Arc::clone(&observed), Arc::clone(&delivered));
            let (first_chunk, second_chunk) = (first_chunk.clone(), second_chunk.clone());
            async move {
                let mut observed = observed.lock().await;
                observed.push(body);
                let first = observed.len() == 1;
                let chunk = if first { first_chunk } else { second_chunk };
                drop(observed);
                delivered.notify_one();
                if !first && block_after_effect {
                    std::future::pending::<()>().await;
                }
                (
                    [(CONTENT_TYPE, "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let provider_task = tokio::spawn(async move { axum::serve(listener, provider).await });
    let make_runtime = || {
        let mut runtime = fixture_runtime(&storage, true);
        runtime.provider_url.clone_from(&endpoint);
        runtime.sandbox = Some(scarlett_runtime::sandbox::AllowedRoots {
            worktree: workspace.path().to_owned(),
            temp: scratch.path().to_owned(),
        });
        runtime
    };
    let registry = test_registry();
    let runtime = make_runtime();
    let turn = runtime
        .start(
            &registry,
            &storage,
            SESSION,
            Some(SESSION),
            None,
            RUN,
            "Original user prompt",
        )
        .await?;
    let worker = tokio::spawn(turn);
    wait_until_parked(&registry, &storage).await?;
    let wait = pending::Wait::load(&storage.pool, RESOURCE, SESSION)
        .await?
        .ok_or("wait was not saved before stream event")?;
    assert_eq!(
        (
            wait.run_id.as_str(),
            wait.call_id.as_str(),
            wait.tool_name.as_str()
        ),
        (RUN, CALL, name)
    );
    let prompts = "SELECT count(*) FROM scarlett_messages WHERE thread_id=$1 AND content::jsonb#>>'{parts,0,text}'='Original user prompt'";
    let waiting: i64 = sqlx::query_scalar(prompts)
        .bind(SESSION)
        .fetch_one(&storage.pool)
        .await?;
    assert_eq!(waiting, 1);
    if matches!(scenario, Scenario::SavedQuestion) {
        assert!(
            wait.answer(
                &storage.pool,
                &WaitAnswer::Interactive(json!("second option"))
            )
            .await?
        );
    }
    if matches!(scenario, Scenario::Interrupted) {
        let (route, answer) = scenario.answer();
        let live = response(&registry, &runtime, &storage, route, &answer, None).await?;
        assert_eq!(live.1["ok"], true);
        wait_for_request(&requests, &notify, 2).await?;
        assert_eq!(
            std::fs::read_to_string(plans.join("effect.md"))?,
            "exactly once"
        );
        std::fs::write(plans.join("effect.md"), "first effect happened")?;
    }
    if matches!(scenario, Scenario::Board) {
        sqlx::query("UPDATE controller_pending_invocations SET dispatched=true WHERE thread_id=$1")
            .bind(SESSION)
            .execute(&storage.pool)
            .await?;
    }
    if matches!(scenario, Scenario::Aborted) {
        let result = super::super::super::abort::handle(
            &registry,
            &storage,
            "code",
            SESSION,
            axum::body::Body::empty(),
            &Default::default(),
            Some(&runtime),
            None,
        )
        .await;
        assert!(result.status().is_success());
        assert!(
            pending::Wait::load(&storage.pool, RESOURCE, SESSION)
                .await?
                .is_none()
        );
    }
    worker.abort();
    assert!(worker.await.is_err() || matches!(scenario, Scenario::Aborted));
    drop(runtime);
    drop(registry);

    if matches!(scenario, Scenario::Revoked) {
        sqlx::query("UPDATE scarlett_threads SET metadata=metadata || $2 WHERE id=$1")
            .bind(SESSION)
            .bind(json!({"disabledTools":[name]}))
            .execute(&storage.pool)
            .await?;
    }
    if matches!(scenario, Scenario::LostAccess) {
        sqlx::query("UPDATE scarlett_threads SET \"resourceId\"='different-owner' WHERE id=$1")
            .bind(SESSION)
            .execute(&storage.pool)
            .await?;
    }
    if matches!(scenario, Scenario::Plan(_)) {
        std::fs::write(plans.join("original.md"), "Changed after review")?;
    }
    let registry = test_registry();
    let runtime = make_runtime();
    let (route, answer) = scenario.answer();
    if matches!(scenario, Scenario::Question) {
        wait_until_parked(&registry, &storage).await?;
        let wrong_thread = response(
            &registry,
            &runtime,
            &storage,
            route,
            &answer,
            Some("wrong-thread"),
        )
        .await?;
        assert_eq!(wrong_thread.0, axum::http::StatusCode::CONFLICT);
        let wrong_run = response(
            &registry,
            &runtime,
            &storage,
            route,
            &json!({"toolCallId":CALL,"runId":"wrong-run","resumeData":"no"}),
            None,
        )
        .await?;
        assert_eq!(wrong_run.1["reason"], "no_pending_suspension");
        let invalid = response(
            &registry,
            &runtime,
            &storage,
            route,
            &json!({"toolCallId":CALL,"runId":RUN,"resumeData":5}),
            None,
        )
        .await?;
        assert_eq!(invalid.1["reason"], "invalid_resume_data");
    }
    let mut finished = if matches!(scenario, Scenario::Aborted | Scenario::LostAccess) {
        None
    } else {
        Some(subscribe(&registry, &storage).await?)
    };
    if matches!(scenario, Scenario::Board | Scenario::Interrupted) {
        wait_for_event(
            finished.as_mut().ok_or("missing interrupted stream")?,
            |event| event["error"]["name"] == "ControllerTurnInterrupted",
        )
        .await?;
    }
    let (first, second) = tokio::join!(
        response(&registry, &runtime, &storage, route, &answer, None),
        response(&registry, &runtime, &storage, route, &answer, None),
    );
    let (first, second) = (first?, second?);
    let accepted = [first.1["ok"] == true, second.1["ok"] == true]
        .into_iter()
        .filter(|accepted| *accepted)
        .count();
    if matches!(
        scenario,
        Scenario::Aborted | Scenario::LostAccess | Scenario::Board | Scenario::Interrupted
    ) {
        assert_eq!(accepted, 0, "{first:?} {second:?}");
        if matches!(scenario, Scenario::Board | Scenario::Interrupted) {
            assert_eq!(first.1["reason"], "interrupted");
        }
        if matches!(scenario, Scenario::Interrupted) {
            assert_eq!(requests.lock().await.len(), 2);
            assert_eq!(
                std::fs::read_to_string(plans.join("effect.md"))?,
                "first effect happened"
            );
        } else {
            assert_eq!(requests.lock().await.len(), 1);
            assert!(!plans.join("effect.md").exists());
        }
        provider_task.abort();
        return Ok(());
    }
    assert_eq!(accepted, 1, "{first:?} {second:?}");
    wait_for_request(&requests, &notify, 2).await?;
    let requests = requests.lock().await;
    let chat = requests[1]["messages"]
        .as_array()
        .ok_or("resumed request missing messages")?;
    let original = requests[0]["messages"]
        .as_array()
        .ok_or("original request missing messages")?;
    assert!(
        original.iter().any(|message| message["role"] == "user"
            && (message["content"] == "Original user prompt"
                || message["content"][0]["text"] == "Original user prompt")),
        "{original:?}"
    );
    assert!(
        chat.starts_with(original),
        "original: {original:?}; resumed: {chat:?}"
    );
    assert_eq!(requests[0]["tools"], requests[1]["tools"]);
    let tool: Vec<_> = chat
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(tool.len(), 1);
    assert_eq!(tool[0]["tool_call_id"], CALL);
    let result = tool[0]["content"]
        .as_str()
        .ok_or("resumed tool result missing")?;
    match scenario {
        Scenario::Question | Scenario::SavedQuestion => assert_eq!(
            serde_json::from_str::<Value>(result)?,
            json!({"answer":"second option"})
        ),
        Scenario::Plan(approved) => {
            let result: Value = serde_json::from_str(result)?;
            assert_eq!(result["planApproved"], approved);
            assert_eq!(result["submittedPlan"]["plan"], PLAN);
            assert_eq!(result["submittedPlan"]["feedback"], "review note");
        }
        Scenario::Tool(true) => assert_eq!(
            std::fs::read_to_string(plans.join("effect.md"))?,
            "exactly once"
        ),
        Scenario::Tool(false) | Scenario::Revoked => {
            assert!(!plans.join("effect.md").exists());
            assert!(
                result.contains(if matches!(scenario, Scenario::Revoked) {
                    "denied by saved permission"
                } else {
                    "not approved"
                }),
                "{result}"
            );
        }
        _ => unreachable!(),
    }
    drop(requests);
    wait_for_event(
        finished.as_mut().ok_or("missing continuation stream")?,
        |event| event["type"] == "agent_end",
    )
    .await?;
    assert!(
        pending::Wait::load(&storage.pool, RESOURCE, SESSION)
            .await?
            .is_none()
    );
    let (opened, remaining): (i64, i64) = sqlx::query_as("SELECT initial_rounds, remaining_rounds FROM public.scarlett_controller_turn_budgets WHERE thread_id=$1 AND resource_id=$2 AND logical_turn_id=$3")
        .bind(SESSION).bind(RESOURCE).bind(RUN).fetch_one(&storage.pool).await?;
    assert_eq!(opened - remaining, 2);
    let results: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_messages m CROSS JOIN LATERAL jsonb_array_elements(m.content::jsonb->'parts') p WHERE m.thread_id=$1 AND p->'toolInvocation'->>'toolCallId'=$2")
        .bind(SESSION).bind(CALL).fetch_one(&storage.pool).await?;
    assert_eq!(results, 1);
    let finished_prompts: i64 = sqlx::query_scalar(prompts)
        .bind(SESSION)
        .fetch_one(&storage.pool)
        .await?;
    assert_eq!(finished_prompts, 1);
    let duplicate = response(&registry, &runtime, &storage, route, &answer, None).await?;
    assert_eq!(duplicate.1["ok"], false);
    provider_task.abort();
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn controller_turn_recovers_questions_plans_and_tool_approvals() -> RoleTestResult {
    for scenario in [
        Scenario::Question,
        Scenario::SavedQuestion,
        Scenario::Plan(true),
        Scenario::Plan(false),
        Scenario::Tool(true),
        Scenario::Tool(false),
    ] {
        exercise(scenario).await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn controller_turn_restart_refuses_revoked_aborted_and_interrupted_actions() -> RoleTestResult
{
    for scenario in [
        Scenario::Revoked,
        Scenario::Aborted,
        Scenario::LostAccess,
        Scenario::Board,
        Scenario::Interrupted,
    ] {
        exercise(scenario).await?;
    }
    Ok(())
}
