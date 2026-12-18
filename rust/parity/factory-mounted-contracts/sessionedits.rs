use super::*;

const PROJECT: &str = "8b000000-0000-4000-8000-000000000001";
const CONNECTION: &str = "8b000000-0000-4000-8000-000000000002";
const REPOSITORY: &str = "8b000000-0000-4000-8000-000000000003";
const INSTALLATION: &str = "8b000000-0000-4000-8000-000000000004";
const SESSION_OWNER: &str = "session-owner-local";
const SESSION_PEER: &str = "session-owner-peer";
const SESSION_PRIVATE: &str = "session-private-peer";
const SESSION_FOREIGN: &str = "session-foreign-org";
const SESSION_START: &str = "session-start-local";
const SESSION_RECREATE: &str = "session-recreate-local";
const SESSION_DELETE: &str = "session-delete-local";
const SESSION_TITLE: &str = "session-title-local";
const SESSION_PARKED: &str = "session-parked-local";
const SESSION_PARKED_PRIVATE: &str = "session-parked-private";
const SESSION_PARKED_APPROVAL: &str = "session-parked-approval-local";
const LINK: &str = "8b000000-0000-4000-8000-000000000005";
const INTEGRATIONS: &[&str] = &["github"];

async fn seed_sessions(pool: &sqlx::PgPool) -> TestResult {
    sqlx::raw_sql(&format!(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ('{PROJECT}', 'local', 'local', 'Session route fixture', now(), now());\
         INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, provider_metadata, created_at) \
         VALUES ('{INSTALLATION}', 'github', 'local', 'local', 'session-route-fixture', '{{}}', now());\
         INSERT INTO source_control_repositories (id, installation_id, external_id, slug, provider_metadata, created_at, updated_at) \
         VALUES ('{REPOSITORY}', '{INSTALLATION}', 'session-route-fixture', 'fixture/session-routes', '{{}}', now(), now());\
         INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ('{CONNECTION}', '{PROJECT}', 'github', '{INSTALLATION}', 'local', now());\
         INSERT INTO factory_project_repositories (id, connection_id, repository_id, created_at, updated_at) \
         VALUES ('{LINK}', '{CONNECTION}', '{REPOSITORY}', now(), now());\
         INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at) VALUES \
         ('8b000000-0000-4000-8000-000000000011', '{SESSION_OWNER}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/owner', 'main', 'Owner fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000012', '{SESSION_PEER}', '{LINK}', '{PROJECT}', 'local', 'peer-user', 'user/peer', 'main', 'Peer fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000013', '{SESSION_PRIVATE}', '{LINK}', '{PROJECT}', 'local', 'peer-user', 'user/private', 'main', 'Private fixture', 'private', now(), now()),\
         ('8b000000-0000-4000-8000-000000000014', '{SESSION_FOREIGN}', '{LINK}', '{PROJECT}', 'other-org', 'other-user', 'user/foreign', 'main', 'Foreign fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000015', '{SESSION_START}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/start', 'main', 'Start fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000016', '{SESSION_RECREATE}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/recreate', 'main', 'Recreate fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000017', '{SESSION_DELETE}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/delete', 'main', 'Delete fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000018', '{SESSION_TITLE}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/title', 'main', 'Original fixture title', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000019', '{SESSION_PARKED}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/parked', 'main', 'Parked fixture', 'org', now(), now()),\
         ('8b000000-0000-4000-8000-000000000020', '{SESSION_PARKED_PRIVATE}', '{LINK}', '{PROJECT}', 'local', 'peer-user', 'user/parked-private', 'main', 'Private parked fixture', 'private', now(), now()),\
         ('8b000000-0000-4000-8000-000000000021', '{SESSION_PARKED_APPROVAL}', '{LINK}', '{PROJECT}', 'local', 'local', 'user/parked-approval', 'main', 'Parked approval fixture', 'org', now(), now());\
         UPDATE source_control_sessions SET resources_migrated_at = created_at, visibility_checked_at = created_at);\
         INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\") \
         VALUES ('{SESSION_TITLE}', '{PROJECT}', 'Thread title', '{{}}', now(), now());\
         INSERT INTO mastra_messages (id, thread_id, content, role, type, \"createdAt\", \"resourceId\") \
         VALUES ('session-title-user-message', '{SESSION_TITLE}', '{{\"format\":2,\"parts\":[{{\"type\":\"text\",\"text\":\"Set the session name\"}}]}}', 'user', 'v2', now(), '{PROJECT}')"
    )).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn mounted_user_session_get_enforces_visibility_and_returns_session_capabilities()
-> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("/web/user-sessions/{SESSION_PEER}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["session"]["sessionId"], SESSION_PEER);
    assert_eq!(detail["session"]["userId"], "peer-user");
    assert_eq!(detail["session"]["resourceId"], PROJECT);
    assert_eq!(detail["session"]["capabilities"]["takeOwnership"], true);
    let (status, hidden) = send(
        &router,
        Method::GET,
        &format!("/web/user-sessions/{SESSION_PRIVATE}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    let (status, foreign) = send(
        &router,
        Method::GET,
        &format!("/web/user-sessions/{SESSION_FOREIGN}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign}");
    Ok(())
}

#[tokio::test]
async fn mounted_user_session_delete_removes_session_row() -> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, body) = send(
        &router,
        Method::DELETE,
        &format!("/web/user-sessions/{SESSION_DELETE}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"removed": true}));
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id = $1)",
    )
    .bind(SESSION_DELETE)
    .fetch_one(&fx.pool)
    .await?;
    assert!(!exists);
    Ok(())
}

#[tokio::test]
async fn mounted_user_session_owner_transfer_checks_expected_owner_and_persists_audit() -> TestResult
{
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, stale) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_PEER}/owner"),
        Some(json!({"expectedOwnerId":"stale-owner"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    assert_eq!(stale["currentOwnerId"], "peer-user");
    let (status, transferred) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_PEER}/owner"),
        Some(json!({"expectedOwnerId":"peer-user"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{transferred}");
    assert_eq!(transferred["session"]["userId"], "local");
    let owner: String =
        sqlx::query_scalar("SELECT user_id FROM source_control_sessions WHERE session_id = $1")
            .bind(SESSION_PEER)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(owner, "local");
    let audits: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'factory.session.owner_transferred' AND metadata->>'fromOwnerId' = 'peer-user' AND metadata->>'toOwnerId' = 'local'").fetch_one(&fx.pool).await?;
    assert_eq!(audits, 1);
    Ok(())
}

#[tokio::test]
async fn mounted_session_visibility_moves_private_threads_and_rejects_invalid_targets() -> TestResult
{
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    sqlx::query("INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\") VALUES ($1, $2, 'Movable thread', jsonb_build_object('factorySessionId', $3), now(), now())")
        .bind(SESSION_OWNER).bind(PROJECT).bind(SESSION_OWNER).execute(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, bad) = send(
        &router,
        Method::PUT,
        &format!("/web/user-sessions/{SESSION_OWNER}/visibility"),
        Some(json!({"visibility":"public"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    let (status, private) = send(
        &router,
        Method::PUT,
        &format!("/web/user-sessions/{SESSION_OWNER}/visibility"),
        Some(json!({"visibility":"private"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{private}");
    assert_eq!(private["session"]["visibility"], "private");
    let resource: String =
        sqlx::query_scalar("SELECT \"resourceId\" FROM mastra_threads WHERE id = $1")
            .bind(SESSION_OWNER)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(resource, "local");
    let (status, shared) = send(
        &router,
        Method::PUT,
        &format!("/web/user-sessions/{SESSION_OWNER}/visibility"),
        Some(json!({"visibility":"org"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_eq!(shared["session"]["visibility"], "org");
    let resource: String =
        sqlx::query_scalar("SELECT \"resourceId\" FROM mastra_threads WHERE id = $1")
            .bind(SESSION_OWNER)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(resource, PROJECT);
    Ok(())
}

#[tokio::test]
async fn mounted_session_title_put_normalizes_and_updates_persisted_session_and_thread()
-> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, title) = send(
        &router,
        Method::PUT,
        &format!("/web/user-sessions/{SESSION_TITLE}/title"),
        Some(json!({"title":"  New\n  title  "})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{title}");
    assert_eq!(title["title"], "New title");
    let (session_title, thread_title): (Option<String>, String) = sqlx::query_as("SELECT s.title, t.title FROM source_control_sessions s JOIN mastra_threads t ON t.id = s.session_id WHERE s.session_id = $1").bind(SESSION_TITLE).fetch_one(&fx.pool).await?;
    assert_eq!(session_title.as_deref(), Some("New title"));
    assert_eq!(thread_title, "New title");
    let (status, invalid) = send(
        &router,
        Method::PUT,
        &format!("/web/user-sessions/{SESSION_TITLE}/title"),
        Some(json!({"title":" \n "})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    Ok(())
}

#[tokio::test]
async fn mounted_session_title_post_reaches_title_generation_without_external_provider_calls()
-> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_START}/title"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(
        response["error"],
        "This session has no conversation to name yet."
    );
    Ok(())
}

#[tokio::test]
async fn mounted_parked_approval_validates_payload_and_reports_absent_waiting_approval()
-> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, invalid) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_PARKED}/parked-approval"),
        Some(json!({"decision":"maybe"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    let (status, not_waiting) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_PARKED}/parked-approval"),
        Some(json!({"decision":"approve"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{not_waiting}");
    assert!(
        not_waiting["error"]
            .as_str()
            .is_some_and(|message| message.contains("not waiting on an approval"))
    );
    let (status, hidden) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_PARKED_PRIVATE}/parked-approval"),
        Some(json!({"decision":"approve"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    Ok(())
}

#[tokio::test]
async fn mounted_sandbox_start_creates_memory_thread_but_reports_no_configured_sandbox()
-> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_START}/sandbox/start"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"], "This session has no sandbox to start.");
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT id, \"resourceId\" FROM mastra_threads WHERE id = $1")
            .bind(SESSION_START)
            .fetch_optional(&fx.pool)
            .await?;
    assert_eq!(row, Some((SESSION_START.to_owned(), PROJECT.to_owned())));
    Ok(())
}

#[tokio::test]
async fn mounted_sandbox_recreate_distinguishes_visible_and_hidden_sessions() -> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let router = integration_router(&fx, INTEGRATIONS);
    let (status, unavailable) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_RECREATE}/sandbox/recreate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{unavailable}");
    assert_eq!(
        unavailable["error"],
        "Recreating sandboxes is not available on this server."
    );
    let (status, hidden) = send(
        &router,
        Method::POST,
        &format!("/web/user-sessions/{SESSION_PRIVATE}/sandbox/recreate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    Ok(())
}
