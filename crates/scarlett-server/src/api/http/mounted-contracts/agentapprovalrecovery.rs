use super::*;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL;
use tower::ServiceExt as _;

const SEND: &str = "/api/agents/code-agent/send-tool-approval";
const RUN: &str = "review-after-restart";

async fn suspend(router: &Router) -> TestResult<u64> {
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
    last["index"]
        .as_u64()
        .ok_or_else(|| "missing event index".into())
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
        let last = suspend(&router).await?;
        let decision = json!({"resourceId":RESOURCE,"threadId":THREAD,
            "toolCallId":"call-task","approved":approved});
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
