use super::*;
use crate::units::contract::{CredentialKind, CredentialStore, NewCredential};

const ORG: &str = "signed-run-organization";
const USER: &str = "signed-run-user";
const SCOPED_SESSION: &str = "d2810000-0000-4000-8000-000000000023";

async fn signed_router(fx: &Fixture, project: &str) -> TestResult<Router> {
    let project_id = uuid::Uuid::parse_str(project)?;
    let id = uuid::Uuid::new_v4();
    let token = format!("signed-run-start-{id}");
    let now = jiff::Timestamp::now();
    CredentialStore::new(fx.pool.clone()).insert(NewCredential {
        id,
        token: &token,
        kind: CredentialKind::Session,
        org_id: ORG,
        user_id: USER,
        project_ids: &[project_id],
        default_project_id: Some(project_id),
        run_id: None,
        sandbox_inventory: false,
        run_tools: false,
        expires_at: now + jiff::Span::new().hours(1),
        created_at: now,
    }).await?;
    let cookie = axum::http::HeaderValue::from_str(&format!("scarlett_session={token}"))?;
    let project = axum::http::HeaderValue::from_str(project)?;
    Ok(integration_router(fx, &["github"]).layer(axum::middleware::map_request(
        move |mut request: Request<Body>| {
            let cookie = cookie.clone();
            let project = project.clone();
            async move {
                request.headers_mut().insert(header::COOKIE, cookie);
                request.headers_mut().insert("x-scarlett-project", project);
                request
            }
        },
    )))
}

fn kickoff() -> Value {
    json!({
        "sessionId": SCOPED_SESSION,
        "threadTitle": "Signed-in work",
        "kickoffKey": KICKOFF,
        "workItem": {"id": CARD, "role": "work", "input": {"title": "Signed-in card"}}
    })
}

#[tokio::test]
async fn signed_user_creates_and_starts_a_project_session() -> TestResult {
    let fx = fixture().await?;
    seed_scoped_run_target(&fx.pool, ORG, USER).await?;
    let router = signed_router(&fx, PROJECT).await?;
    let path = format!("/web/source-control/projects/{LINK}/sessions");
    let (status, created) = send(&router, Method::POST, &path, Some(json!({
        "sessionId": SCOPED_SESSION, "baseBranch": "main", "visibility": "private"
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["session"]["userId"], USER);
    let (status, response) = send(&router, Method::POST,
        &format!("/web/factory/projects/{PROJECT}/runs/start"), Some(kickoff())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{response}");
    let prepared = &response["prepared"];
    assert_eq!(prepared["workItemId"], CARD);
    assert_eq!(prepared["threadId"], SCOPED_SESSION);
    assert_eq!(prepared["kickoffStatus"], "sent");
    assert_scoped_dispatch(&fx.pool, prepared["bindingId"].as_str().ok_or("missing binding")?).await
}

async fn assert_scoped_dispatch(pool: &sqlx::PgPool, binding: &str) -> TestResult {
    let rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT org_id, factory_project_id FROM source_control_sessions WHERE session_id = $1
           UNION ALL SELECT org_id, project_id::text FROM scarlett_threads WHERE id = $1
           UNION ALL SELECT org_id, factory_project_id FROM factory_run_bindings WHERE id::text = $2
           UNION ALL SELECT org_id, factory_project_id FROM factory_pending_starts WHERE kickoff_key = $3
           UNION ALL SELECT org_id, factory_project_id FROM factory_board_items WHERE id::text = $4 AND sessions->'work'->>'sessionId' = $1
           UNION ALL SELECT org_id, factory_project_id FROM factory_board_versions WHERE org_id = $5 AND factory_project_id = $6"#,
    ).bind(SCOPED_SESSION).bind(binding).bind(KICKOFF).bind(CARD).bind(ORG).bind(PROJECT).fetch_all(pool).await?;
    assert_eq!(rows, vec![(ORG.to_owned(), PROJECT.to_owned()); 6]);
    let (resource, owner): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "resourceId", metadata->>'ownerId' FROM scarlett_threads WHERE id = $1"#,
    ).bind(SCOPED_SESSION).fetch_one(pool).await?;
    assert_eq!(resource, USER);
    assert_eq!(owner.as_deref(), Some(USER));
    Ok(())
}

#[tokio::test]
async fn another_project_cannot_create_a_session_or_start_the_card() -> TestResult {
    let fx = fixture().await?;
    seed_scoped_run_target(&fx.pool, ORG, USER).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::uuid, $2, $3, 'Other project')")
        .bind(SECOND_PROJECT).bind(ORG).bind(USER).execute(&fx.pool).await?;
    let denied = signed_router(&fx, SECOND_PROJECT).await?;
    let (status, body) = send(&denied, Method::POST,
        &format!("/web/source-control/projects/{LINK}/sessions"),
        Some(json!({"sessionId": SCOPED_SESSION}))).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(&denied, Method::POST,
        &format!("/api/agent-controller/code/sessions"),
        Some(json!({"sessionId": SCOPED_SESSION, "factoryProjectId": PROJECT, "factoryWorkItemId": WORK_ITEM}))).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let mut request = kickoff();
    request["sessionId"] = json!(SESSION);
    let (status, body) = send(&denied, Method::POST,
        &format!("/web/factory/projects/{PROJECT}/runs/start"), Some(request)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let writes: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM source_control_sessions WHERE session_id = $1) +
                (SELECT count(*) FROM scarlett_threads WHERE id IN ($1, $2)) +
                (SELECT count(*) FROM factory_run_bindings WHERE work_item_id = $3) +
                (SELECT count(*) FROM factory_pending_starts WHERE kickoff_key = $4)",
    ).bind(SCOPED_SESSION).bind(SESSION).bind(CARD).bind(KICKOFF).fetch_one(&fx.pool).await?;
    assert_eq!(writes, 0);
    let (revision, sessions): (i64, Value) = sqlx::query_as(
        "SELECT revision::bigint, sessions FROM factory_board_items WHERE id::text = $1",
    ).bind(CARD).fetch_one(&fx.pool).await?;
    assert_eq!((revision, sessions), (7, json!({})));
    Ok(())
}

#[tokio::test]
async fn signed_card_draft_keeps_its_account_and_project() -> TestResult {
    let fx = fixture().await?;
    seed_scoped_run_target(&fx.pool, ORG, USER).await?;
    let router = signed_router(&fx, PROJECT).await?;
    let (status, body) = send(&router, Method::POST, "/api/agent-controller/code/sessions",
        Some(json!({"sessionId": SCOPED_SESSION, "threadId": SCOPED_SESSION, "resourceId": USER,
            "factoryProjectId": PROJECT, "factoryWorkItemId": WORK_ITEM}))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["resourceId"], USER);
    let (org, owner, project, thread_project, card): (String, String, String, String, Option<String>) =
        sqlx::query_as("SELECT s.org_id, s.user_id, s.factory_project_id::text, t.project_id::text,
            t.metadata->>'factoryWorkItemId' FROM source_control_sessions s
            JOIN scarlett_threads t ON t.id = s.session_id AND t.org_id = s.org_id WHERE s.session_id = $1")
            .bind(SCOPED_SESSION).fetch_one(&fx.pool).await?;
    assert_eq!((org.as_str(), owner.as_str(), project.as_str(), thread_project.as_str(), card.as_deref()),
        (ORG, USER, PROJECT, PROJECT, Some(WORK_ITEM)));
    Ok(())
}
