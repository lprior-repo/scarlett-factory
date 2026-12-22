use super::*;
const SIGNAL: &str = "/api/agents/code-agent/signals";

#[tokio::test]
async fn idle_signal_persist_and_discard_do_not_start_models() -> TestResult {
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
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT content::text FROM scarlett_messages WHERE thread_id=$1")
            .bind(thread)
            .fetch_all(&fixture.pool)
            .await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].contains("stored notice"));
    assert!(provider.requests().is_empty());
    Ok(())
}
