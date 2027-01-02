use super::*;
use scarlett_runtime::pg::memory_api::{self, MemoryScope};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{sync::Notify, task::JoinSet, time::timeout};

const WAIT: Duration = Duration::from_secs(8);
const THREAD: &str = "remote-abort-thread";
const RUN: &str = "remote-abort-run";

async fn held_tool_provider() -> Result<(String, Arc<Notify>, Arc<Notify>, Arc<AtomicUsize>, JoinSet<()>), Box<dyn Error>> {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));
    let state = (entered.clone(), release.clone(), requests.clone());
    let app = Router::new().route("/v1/responses", post(move || {
        let (entered, release, requests) = state.clone();
        async move {
            let first = requests.fetch_add(1, Ordering::SeqCst) == 0;
            if first {
                entered.notify_one();
                release.notified().await;
            }
            Json(json!({"id":"task-response","status":"completed","output":[{
                "id":"item-task","type":"function_call","call_id":"call-task","name":"task_write",
                "status":"completed","arguments":r#"{"tasks":[{"content":"Must not persist","status":"pending","activeForm":"Writing"}]}"#,
            }]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let mut server = JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await.expect("test provider"); });
    Ok((base, entered, release, requests, server))
}

#[tokio::test]
async fn remote_abort_wakes_buffered_worker_and_blocks_task_writes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let remote = crate::units::test_app(crate::units::agent_controller::test_support::storage_at(&db.url()));
    let scope = MemoryScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT);
    assert!(memory_api::ensure_thread(&pool, &scope, THREAD, "local").await?);
    let (base, entered, release, requests, _server) = held_tool_provider().await?;
    let router = router.layer(Extension(ProviderEndpointOverride { base, key: KEY.to_owned() }));
    let body = json!({"model":"openai/gpt-4o-mini","messages":PROMPT,"runId":RUN,
        "activeTools":["task_write"],"memory":{"thread":THREAD,"resource":"local"}});
    let busy = tokio::spawn(async move {
        send(&router, Method::POST, "/api/agents/code-agent/generate", Some(body))
            .await.map_err(|error| error.to_string())
    });
    timeout(WAIT, entered.notified()).await?;
    let path = format!("/api/agents/code-agent/runs/{RUN}/abort");
    let (status, accepted) = timeout(WAIT, send(&remote, Method::POST, &path, None)).await??;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["aborted"], true);
    crate::units::agent_subscribe::lease::renew_tracked_now(&pool).await;
    let (status, result) = timeout(WAIT, busy).await??.map_err(std::io::Error::other)?;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_eq!(result["error"], "Run aborted");
    release.notify_one();
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let writes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_thread_state WHERE \"threadId\"=$1 AND type='task'",
    ).bind(THREAD).fetch_one(&pool).await?;
    assert_eq!(writes, 0);
    let (_, repeated) = send(&remote, Method::POST, &path, None).await?;
    assert_eq!(repeated["aborted"], false);
    Ok(())
}
