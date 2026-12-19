use super::*;

const THREAD_ID: &str = "mounted-network-memory-thread";
const MESSAGE_ID: &str = "mounted-network-memory-message";

#[tokio::test]
async fn network_memory_status_and_thread_lifecycle_round_trip() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/memory/network/status?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"], true);

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/network/threads?agentId=code-agent",
        Some(json!({
            "threadId":THREAD_ID,
            "resourceId":"local",
            "title":"Network thread",
            "metadata":{"origin":"mounted-contract"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], THREAD_ID);
    assert_eq!(created["resourceId"], "local");
    assert_eq!(created["title"], "Network thread");
    assert_eq!(created["metadata"]["origin"], "mounted-contract");

    let (status, listed) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads?resourceId=local&orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(
        listed["threads"]
            .as_array()
            .ok_or("thread list missing threads")?
            .iter()
            .any(|thread| thread["id"] == THREAD_ID && thread["title"] == "Network thread")
    );

    let (status, fetched) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/mounted-network-memory-thread?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["id"], THREAD_ID);
    assert_eq!(fetched["metadata"]["origin"], "mounted-contract");

    let (status, updated) = send(
        &router,
        Method::PATCH,
        "/api/memory/network/threads/mounted-network-memory-thread?agentId=code-agent",
        Some(json!({
            "title":"Updated network thread",
            "metadata":{"origin":"mounted-contract","revision":2}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["id"], THREAD_ID);
    assert_eq!(updated["title"], "Updated network thread");
    assert_eq!(updated["metadata"]["revision"], 2);

    let (status, reloaded) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/mounted-network-memory-thread?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["title"], "Updated network thread");
    assert_eq!(reloaded["metadata"]["origin"], "mounted-contract");
    assert_eq!(reloaded["metadata"]["revision"], 2);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/memory/network/threads/mounted-network-memory-thread?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["result"], "Thread deleted");

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/mounted-network-memory-thread?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["error"], "Thread not found");
    Ok(())
}

#[tokio::test]
async fn network_messages_save_read_and_delete_round_trip() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/network/threads?agentId=code-agent",
        Some(json!({
            "threadId":THREAD_ID,
            "resourceId":"local",
            "title":"Message owner"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let message_content = json!({
        "format":2,
        "parts":[{"type":"text","text":"network message payload"}]
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/memory/network/save-messages?agentId=code-agent",
        Some(json!({
            "messages":[{
                "id":MESSAGE_ID,
                "threadId":THREAD_ID,
                "resourceId":"local",
                "role":"user",
                "content":message_content,
                "createdAt":"2025-02-01T00:00:00.000Z"
            }]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["messages"][0]["id"], MESSAGE_ID);
    assert_eq!(saved["messages"][0]["content"], message_content);

    let (status, read) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/mounted-network-memory-thread/messages?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["total"], 1);
    assert_eq!(read["messages"][0]["id"], MESSAGE_ID);
    assert_eq!(read["messages"][0]["threadId"], THREAD_ID);
    assert_eq!(read["messages"][0]["resourceId"], "local");
    assert_eq!(read["messages"][0]["role"], "user");
    assert_eq!(read["messages"][0]["content"], message_content);

    let (status, deleted) = send(
        &router,
        Method::POST,
        "/api/memory/network/messages/delete?agentId=code-agent",
        Some(json!({"messageIds":[MESSAGE_ID]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"success":true,"message":"1 message deleted successfully"})
    );

    let (status, after_delete) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/mounted-network-memory-thread/messages?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_delete}");
    assert_eq!(after_delete["total"], 0);
    assert_eq!(after_delete["messages"], json!([]));
    Ok(())
}
