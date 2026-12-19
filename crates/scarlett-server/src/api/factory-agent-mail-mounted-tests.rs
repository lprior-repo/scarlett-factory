use super::*;
const SEND: &str = "/api/agents/code-agent/send-message";
const SIGNAL: &str = "/api/agents/code-agent/signals";

#[tokio::test]
async fn active_messages_reach_the_same_run_and_persist_in_order() -> TestResult {
    for streaming in [false, true] {
        let fixture = fixture().await?;
        let thread = "active-delivery";
        seed_thread(&fixture.pool, thread, RESOURCE).await?;
        let mut provider = Loopback::start(true).await?;
        let router = provider.router(fixture.router.clone());
        let id = "held-active-turn";
        let task = send_task(
            &router,
            if streaming {
                "/api/agents/code-agent/stream"
            } else {
                MODEL_PATH
            },
            json!({
                "runId":id,"model":MODEL,"activeTools":[],"messages":[{"role":"user","content":"first turn"}],"memory":{"thread":thread,"resource":RESOURCE}
            }),
        );
        let first = provider.next_request().await?;
        assert!(contains_provider_text(&first, "first turn"));
        let (status,receipt)=send(&router,SEND,json!({"threadId":thread,"resourceId":RESOURCE,"message":"add a paragraph","ifActive":{"attributes":{"priority":"now"}},"ifIdle":{"attributes":{"priority":"later"}}})).await?;
        assert_eq!(status, StatusCode::OK, "{receipt}");
        assert_eq!(receipt["runId"], id);
        assert_eq!(receipt["signal"]["attributes"]["priority"], "now");
        let (status,signal)=send(&router,SIGNAL,json!({"runId":id,"signal":{"type":"reactive","tagName":"note","contents":"second instruction"}})).await?;
        assert_eq!(status, StatusCode::OK, "{signal}");
        assert_eq!(signal["runId"], id);
        let (status, _) = send(
            &router,
            SEND,
            json!({"runId":id,"message":"ignore me","ifActive":{"behavior":"discard"}}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        provider.release_first()?;
        let (status, body) = task.join().await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        if !streaming {
            assert_eq!(body["text"], "loopback response 1", "{body}");
        }
        let second = provider.next_request().await?;
        assert_eq!(provider.requests().len(), 2);
        assert!(
            contains_provider_text(&second, "loopback response 0"),
            "{second}"
        );
        assert!(
            contains_provider_text(&second, "add a paragraph"),
            "{second}"
        );
        assert!(
            contains_provider_text(&second, "<note>second instruction</note>"),
            "{second}"
        );
        assert!(!contains_provider_text(&second, "ignore me"));
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT content::text FROM mastra_messages WHERE thread_id=$1 ORDER BY \"createdAt\"",
        )
        .bind(thread)
        .fetch_all(&fixture.pool)
        .await?;
        let history = rows.join("\n");
        assert!(
            history.contains("loopback response 0") && history.contains("loopback response 1"),
            "{history}"
        );
        assert!(
            history
                .find("add a paragraph")
                .ok_or("missing user message")?
                < history.find("second instruction").ok_or("missing signal")?
        );
        assert!(!history.contains("ignore me"));
        assert_eq!(
            send(&router, SEND, json!({"runId":id,"message":"stale"}))
                .await?
                .0,
            StatusCode::NOT_FOUND
        );
    }
    Ok(())
}

#[tokio::test]
async fn idle_signal_persist_discard_and_scope_checks_do_not_start_models() -> TestResult {
    let fixture = fixture().await?;
    let thread = "idle-signal-target";
    seed_thread(&fixture.pool, thread, RESOURCE).await?;
    let provider = Loopback::start(false).await?;
    let router = provider.router(fixture.router.clone());
    for (behavior, transient, contents) in [
        ("persist", false, "stored notice"),
        ("discard", false, "dropped notice"),
        ("persist", true, "temporary notice"),
    ] {
        let (status,body)=send(&router,SIGNAL,json!({"threadId":thread,"resourceId":RESOURCE,"signal":{"type":"reactive","tagName":"notice","contents":contents,"transient":transient},"ifIdle":{"behavior":behavior}})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["runId"].is_string());
        assert_eq!(body["runId"], body["signal"]["id"]);
    }
    assert_eq!(send(&router,SEND,json!({"threadId":thread,"resourceId":"foreign","message":"denied","ifIdle":{"behavior":"persist"}})).await?.0,StatusCode::FORBIDDEN);
    assert_eq!(send(&router,SEND,json!({"threadId":thread,"resourceId":RESOURCE,"message":{"contents":"denied","author":"assistant"}})).await?.0,StatusCode::BAD_REQUEST);
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT content::text FROM mastra_messages WHERE thread_id=$1")
            .bind(thread)
            .fetch_all(&fixture.pool)
            .await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].contains("stored notice"));
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn idle_message_wakes_the_target_thread() -> TestResult {
    let fx = fixture().await?;
    let mut provider = Loopback::start(false).await?;
    let router = provider.router(fx.router.clone());
    let (status,body)=send(&router,SEND,json!({"threadId":"wake-me","resourceId":RESOURCE,"message":"wake this thread","ifIdle":idle_options()})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["signal"]["type"], "user");
    assert_ne!(body["runId"], body["signal"]["id"]);
    assert!(contains_provider_text(
        &provider.next_request().await?,
        "wake this thread"
    ));
    Ok(())
}
