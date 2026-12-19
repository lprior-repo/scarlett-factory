use super::*;
use std::sync::{Arc, Mutex};

async fn capture_generated_title(
    axum::extract::State(requests): axum::extract::State<
        Arc<Mutex<Vec<(axum::http::HeaderMap, Value)>>>,
    >,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> axum::Json<Value> {
    if let Ok(mut requests) = requests.lock() {
        requests.push((headers, body));
    }
    axum::Json(json!({
        "choices":[{"message":{"role":"assistant","content":"Generated from loopback"}}]
    }))
}

#[tokio::test]
async fn mounted_session_title_post_generates_over_loopback_and_persists_both_titles() -> TestResult
{
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let requests = Arc::new(Mutex::new(Vec::<(axum::http::HeaderMap, Value)>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let provider = axum::Router::new()
            .route(
                "/v1/chat/completions",
                axum::routing::post(capture_generated_title),
            )
            .with_state(Arc::clone(&requests));
        let provider_task = tokio::spawn(async move { axum::serve(listener, provider).await });

        run_with_provider(&base, "gentitle-loopback-key").await?;
        provider_task.abort();
        let requests = requests.lock().map_err(|error| error.to_string())?;
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].0[axum::http::header::AUTHORIZATION],
            "Bearer gentitle-loopback-key"
        );
        assert_eq!(requests[0].1["model"], "openai/gentitle-test-model");
        assert_eq!(requests[0].1["messages"][1]["role"], "user");
        assert!(
            requests[0].1["messages"][1]["content"]
                .as_str()
                .is_some_and(|transcript| transcript.contains("Set the session name"))
        );
        assert!(
            requests[0].1["messages"][0]["content"]
                .as_str()
                .is_some_and(|instructions| instructions.contains("short title"))
        );

        return Ok(());
    }
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_TITLE}/title"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["title"], "Generated from loopback");

    let (session_title, thread_title): (Option<String>, String) = sqlx::query_as(
        "SELECT s.title, t.title FROM source_control_sessions s \
         JOIN mastra_threads t ON t.id = s.session_id WHERE s.session_id = $1",
    )
    .bind(SESSION_TITLE)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(session_title.as_deref(), Some("Generated from loopback"));
    assert_eq!(thread_title, "Generated from loopback");
    let pinned: Option<String> = sqlx::query_scalar(
        "SELECT metadata::jsonb ->> 'titlePinned' FROM mastra_threads WHERE id = $1",
    )
    .bind(SESSION_TITLE)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(pinned.as_deref(), Some("false"));

    Ok(())
}
