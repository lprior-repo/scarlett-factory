use super::*;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL;
use tower::ServiceExt as _;

const SEND: &str = "/api/agents/code-agent/send-tool-approval";
const RUN: &str = "review-after-restart";

async fn suspend(router: &Router) -> TestResult<(u64, Value)> {
    let mut body = generate_body(Some((THREAD, RESOURCE)));
    body["requireToolApproval"] = json!(true);
    body["runId"] = json!(RUN);
    let (status, _, bytes) = raw(
        router,
        Method::POST,
        "/api/agents/code-agent/stream-legacy",
        Some(body),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let frames = decode(&bytes)?;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "tool-call-approval"
                && frame["payload"]["toolCallId"] == "call-task")
    );
    let last = frames.last().ok_or("no suspension")?;
    assert_eq!(last["payload"]["finishReason"], "suspended");
    Ok((last["index"].as_u64().ok_or("missing event index")?, approval_binding(std::str::from_utf8(&bytes)?)?))
}

const FOLLOW_UP_RUN: &str = "approved-buffered-follow-up";
pub(super) const FOLLOW_UP_MESSAGE: &str = "Include this follow-up after the approved tool result.";

async fn approve_with_pending_follow_up(fx: &Fixture, router: &Router, binding: Value) -> TestResult<Value> {
    let mut barrier = fx.pool.begin().await?;
    sqlx::query("LOCK TABLE scarlett_messages IN ACCESS EXCLUSIVE MODE").execute(&mut *barrier).await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *barrier).await?;
    let approval = {
        let router = router.clone();
        tokio::spawn(async move {
            send(&router, Method::POST, &task_decision_route("generate", true), Some(json!({
                "runId":FOLLOW_UP_RUN,"toolCallId":"call-task","approvalBinding":binding
            }))).await.map_err(|error| error.to_string())
        })
    };
    timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))"
            ).bind(blocker).fetch_one(&fx.pool).await?;
            if waiting { return Ok::<_, sqlx::Error>(()); }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await??;
    let (status, receipt) = send(router, Method::POST, "/api/agents/code-agent/send-message", Some(json!({
        "resourceId":RESOURCE,"threadId":THREAD,"message":FOLLOW_UP_MESSAGE
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt["runId"], FOLLOW_UP_RUN, "{receipt}");
    barrier.commit().await?;
    let (status, pending) = timeout(Duration::from_secs(5), approval).await???;
    assert_eq!(status, StatusCode::OK, "{pending}");
    Ok(pending)
}

fn assert_follow_up_after_tool(request: &Value) -> TestResult {
    let input = request["input"].as_array().ok_or("missing continuation items")?;
    let result = input.iter().position(is_result).ok_or("missing approved result")?;
    let indices: Vec<_> = input.iter().enumerate().filter(|(_, item)| {
        item["role"] == "user" && item["content"][0]["text"] == FOLLOW_UP_MESSAGE
    }).map(|(index, _)| index).collect();
    assert_eq!(indices.len(), 1, "{input:?}");
    assert!(result < indices[0], "{input:?}");
    Ok(())
}

#[tokio::test]
async fn approved_buffered_task_keeps_delivered_follow_up_after_restart() -> TestResult {
    let fx = fixture().await?;
    seed_thread(&fx).await?;
    audit_task_writes(&fx).await?;
    let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
    let router = routed(router_for(&fx).await?, base.clone());
    let binding = suspend_task(&router, "generate", FOLLOW_UP_RUN, generate_body(Some((THREAD, RESOURCE)))).await?;
    let suspended = approve_with_pending_follow_up(&fx, &router, binding).await?;
    assert_eq!(suspended["finishReason"], "suspended", "{suspended}");
    assert_eq!(writes(&fx).await?, 1);
    assert!(stored_tasks(&fx).await?.is_some());
    let checkpoint: Value = sqlx::query_scalar("SELECT snapshot FROM scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2")
        .bind(NATIVE_AGENT_APPROVAL).bind(FOLLOW_UP_RUN).fetch_one(&fx.pool).await?;
    assert_follow_up_after_tool(&checkpoint["wire"])?;
    assert_eq!(checkpoint["delivered"].as_array().map(Vec::len), Some(1));
    drop(router);
    let router = routed(router_for(&fx).await?, base);
    let (status, pending) = send(&router, Method::GET, "/api/agents/code-agent/suspended-runs", None).await?;
    assert_eq!(status, StatusCode::OK, "{pending}");
    let call = &pending["runs"][0]["toolCalls"][0];
    assert_eq!(call["toolCallId"], "call-follow-up");
    let (status, final_reply) = send(&router, Method::POST, &task_decision_route("generate", true), Some(json!({
        "runId":FOLLOW_UP_RUN,"toolCallId":call["toolCallId"],"approvalBinding":call["approvalBinding"]
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{final_reply}");
    assert_eq!(final_reply["text"], "Task persisted");
    assert_eq!(writes(&fx).await?, 1);
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id=$1 AND role='user' AND position($2 in content)>0")
        .bind(THREAD).bind(FOLLOW_UP_MESSAGE).fetch_one(&fx.pool).await?;
    assert_eq!(saved, 1);
    let requests = requests.lock().map_err(|_| "request capture poisoned")?;
    assert_eq!(requests.len(), 3);
    assert_follow_up_after_tool(&requests[1])?;
    assert_follow_up_after_tool(&requests[2])?;
    Ok(())
}

fn decode(bytes: &[u8]) -> TestResult<Vec<Value>> {
    Ok(std::str::from_utf8(bytes)?
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

async fn writes(fx: &Fixture) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM task_write_audit WHERE thread_id=$1")
            .bind(THREAD)
            .fetch_one(&fx.pool)
            .await?,
    )
}

#[tokio::test]
async fn scoped_approval_rejects_unknown_foreign_and_repeated_decisions() -> TestResult {
    for approved in [true, false] {
        let fx = fixture().await?;
        audit_task_writes(&fx).await?;
        let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
        let router = routed(router_for(&fx).await?, base);
        let (last, binding) = suspend(&router).await?;
        let decision = json!({"resourceId":RESOURCE,"threadId":THREAD,
            "toolCallId":"call-task","approved":approved,"approvalBinding":binding});
        for field in ["resourceId", "threadId", "toolCallId"] {
            let mut foreign = decision.clone();
            foreign[field] = json!("unknown");
            let (status, _) = send(&router, Method::POST, SEND, Some(foreign)).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{field}");
        }
        let mut invalid = decision.clone();
        invalid["approved"] = json!("false");
        assert_eq!(
            send(&router, Method::POST, SEND, Some(invalid)).await?.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(writes(&fx).await?, 0);
        let (status, ack) = send(&router, Method::POST, SEND, Some(decision.clone())).await?;
        assert_eq!(status, StatusCode::OK, "{ack}");
        assert_eq!(
            ack,
            json!({"accepted":true,"runId":RUN,"toolCallId":"call-task"})
        );
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/api/agents/code-agent/observe")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-scarlett-project", V1_PROJECT)
            .header("content-type", "application/json")
            .header("last-event-id", last.to_string())
            .body(Body::from(json!({"runId":RUN}).to_string()))?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let events = decode(&to_bytes(response.into_body(), 1_048_576).await?)?;
        for (index, event) in (last + 1..).zip(&events) {
            assert_eq!(event["index"], index);
        }
        assert_eq!(events.last().ok_or("no continuation")?["type"], "finish");
        let output = assert_provider_continuation(&requests)?;
        if approved {
            assert_eq!(stored_tasks(&fx).await?, Some(output["tasks"].clone()));
        } else {
            assert_eq!(output["error"], "Tool call was not approved by the user");
        }
        let (status, _) = send(&router, Method::POST, SEND, Some(decision)).await?;
        assert!(matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::CONFLICT
        ));
        assert_eq!(writes(&fx).await?, i64::from(approved));
    }
    Ok(())
}

#[tokio::test]
async fn restart_after_approval_resumes_once_without_a_second_decision() -> TestResult {
    for route in ["resume-stream", "resume-stream-until-idle", "recover"] {
        let fx = fixture().await?;
        audit_task_writes(&fx).await?;
        let (base, requests, _server) = mock_provider("task_write", WRITE).await?;
        let router = routed(router_for(&fx).await?, base.clone());
        suspend(&router).await?;
        drop(router);
        let changed = sqlx::query(
            r#"UPDATE public.scarlett_workflow_snapshot
               SET snapshot=jsonb_set(snapshot,'{calls,0,approved}','true') ||
                   jsonb_build_object('status','resuming','claim','lost-owner',
                       'rollbackIndex','0','rollbackCall',snapshot#>'{calls,0}','claimExpiresAt',0)
               WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'status'='suspended'"#,
        )
        .bind(NATIVE_AGENT_APPROVAL)
        .bind(RUN)
        .execute(&fx.pool)
        .await?;
        assert_eq!(changed.rows_affected(), 1);
        let fresh = routed(router_for(&fx).await?, base);
        let path = format!("/api/agents/code-agent/{route}");
        let body = json!({"runId":RUN});
        if route == "recover" {
            let other = "5aa00000-0000-4000-8000-000000000001";
            seed_mcp_project(&fx, "local", other).await?;
            let (status, _, _) = raw_project(&fresh, Method::POST, &path, Some(other), Some(body.clone())).await?;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(writes(&fx).await?, 0);
        }
        let (status, _, bytes) = raw(&fresh, Method::POST, &path, Some(body.clone())).await?;
        let text = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("Task persisted"), "{text}");
        assert_eq!(assert_provider_continuation(&requests)?["isError"], false);
        assert_eq!(
            send(&fresh, Method::POST, &path, Some(body)).await?.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(writes(&fx).await?, 1);
    }
    Ok(())
}
