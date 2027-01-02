use super::*;
use scarlett_core::contracts::gitlab_reference::{
    encode_canonical_source_id, encode_issue_reference,
};
use std::sync::Arc;

const PROJECT: &str = "71000000-0000-4000-8000-000000000001";
const PROJECT_REPOSITORY: &str = "71000000-0000-4000-8000-000000000002";
const CONNECTION: &str = "71000000-0000-4000-8000-000000000003";
const INSTALLATION: &str = "71000000-0000-4000-8000-000000000004";
const REPOSITORY: &str = "71000000-0000-4000-8000-000000000005";
const ISSUE_SUBSCRIPTION: &str = "71000000-0000-4000-8000-000000000006";

#[tokio::test]
async fn gitlab_oauth_rejects_denied_malformed_and_unknown_callbacks() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &["gitlab"]);
    for (query, expected) in [
        ("error=access_denied", "gitlab_oauth_denied"),
        ("state=bad&code=test", "invalid_gitlab_oauth_callback"),
        (
            "state=00000000-0000-4000-8000-000000000001&code=test",
            "invalid_or_expired_gitlab_oauth_state",
        ),
    ] {
        let path = format!("/auth/gitlab/callback?{query}");
        let (status, headers, body) = raw(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
        assert!(!headers.contains_key(header::LOCATION));
        assert_eq!(serde_json::from_slice::<Value>(&body)?["error"], expected);
    }
    Ok(())
}

struct GitLabServer {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl GitLabServer {
    async fn start() -> TestResult<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let app = axum::Router::new().fallback(gitlab_response);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            base_url: format!("http://{address}"),
            task,
        })
    }

    fn host(&self) -> TestResult<String> {
        Ok(url::Url::parse(&self.base_url)?
            .host_str()
            .ok_or("GitLab fixture host missing")?
            .to_owned()
            + ":"
            + &url::Url::parse(&self.base_url)?
                .port()
                .ok_or("GitLab fixture port missing")?
                .to_string())
    }
}

impl Drop for GitLabServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn gitlab_response(request: axum::extract::Request) -> axum::Json<Value> {
    let path = request.uri().path();
    let body = match path {
        "/api/v4/user" => json!({"id":1,"username":"fixture-user"}),
        "/api/v4/projects" => json!([{
            "id":9901,
            "path_with_namespace":"group/zeta",
            "default_branch":"trunk",
            "web_url":"http://gitlab.fixture/group/zeta"
        }]),
        "/api/v4/projects/9901" => json!({"id":9901,"path_with_namespace":"group/zeta"}),
        "/api/v4/projects/9901/issues" => json!([{
            "id":11001,
            "iid":7,
            "title":"Fixture issue",
            "state":"opened",
            "labels":["bug"],
            "assignee":{"name":"  Ada Maintainer  ","username":"ada"},
            "author":{"name":"Lin Author","username":"lin"},
            "user_notes_count":1,
            "description":"  Reproduce the failure  ",
            "web_url":"http://gitlab.fixture/group/zeta/-/issues/7",
            "created_at":"2026-02-01T00:00:00Z",
            "updated_at":"2026-02-02T00:00:00Z"
        }]),
        "/api/v4/projects/9901/issues/7/notes" => json!([
            {"system":true,"body":"system event"},
            {"system":false,"body":"User-visible note","author":{"name":"Reviewer"},"created_at":"2026-02-03T00:00:00Z"}
        ]),
        "/api/v4/projects/9901/merge_requests/8" => json!({
            "iid":8,
            "title":"Fixture merge request",
            "web_url":"http://gitlab.fixture/group/zeta/-/merge_requests/8",
            "author":{"name":"Merge Author"},
            "assignees":[{"username":"assignee"}],
            "reviewers":[{"username":"reviewer"}],
            "target_branch":"trunk",
            "source_branch":"feature/evidence",
            "description":"  Review this change  ",
            "created_at":"2026-02-04T00:00:00Z",
            "updated_at":"2026-02-05T00:00:00Z"
        }),
        _ => json!({"error":"unexpected GitLab fixture request","path":path}),
    };
    axum::Json(body)
}

async fn gitlab_router(fx: &Fixture, base_url: &str) -> TestResult<axum::Router> {
    let mut storage =
        crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.gitlab = Some(Arc::new(crate::units::gitlab::DirectGitLab::new(
        base_url,
        "synthetic-gitlab-token",
    )?));
    Ok(crate::units::test_app(storage))
}

async fn insert_project(pool: &sqlx::PgPool, id: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'GitLab route fixture', now(), now())",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn gitlab_status_projects_and_registration_are_served_by_the_configured_router() -> TestResult
{
    let fx = fixture().await?;
    let upstream = GitLabServer::start().await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;

    let (status, status_body) = send(&router, Method::GET, "/web/gitlab/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["enabled"], true);
    assert_eq!(status_body["mode"], "direct");
    assert_eq!(status_body["accounts"], json!([upstream.host()?]));

    let (status, projects) = send(&router, Method::GET, "/web/gitlab/projects", None).await?;
    assert_eq!(status, StatusCode::OK, "{projects}");
    let project = projects["projects"]
        .as_array()
        .and_then(|projects| projects.first())
        .ok_or("project discovery returned no projects")?;
    assert_eq!(project["name"], "group/zeta");
    assert_eq!(project["projectId"], "9901");
    assert_eq!(project["defaultBranch"], "trunk");
    let source_id = project["id"].as_str().ok_or("project source id missing")?;

    let (status, registered) = send(
        &router,
        Method::POST,
        "/web/gitlab/projects/registration",
        Some(json!({"sourceId":source_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{registered}");
    assert_eq!(registered["project"]["name"], "group/zeta");
    assert_eq!(registered["project"]["projectId"], "9901");
    let installation_id = registered["project"]["installationStorageId"]
        .as_str()
        .ok_or("registration omitted stored installation ID")?;
    let stored: (String, String, String) = sqlx::query_as(
        "SELECT integration_id, external_id, provider_metadata->>'host' FROM source_control_installations WHERE id::text=$1",
    )
    .bind(installation_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored, ("gitlab".into(), "direct".into(), upstream.host()?));
    Ok(())
}

#[tokio::test]
async fn gitlab_issue_detail_reads_the_routed_issue_and_user_notes() -> TestResult {
    let fx = fixture().await?;
    let upstream = GitLabServer::start().await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    insert_project(&fx.pool, PROJECT).await?;

    let host = upstream.host()?;
    let source_id = encode_canonical_source_id(&host, "9901");
    let issue_id = encode_issue_reference(&json!({
        "version":2,
        "host":host,
        "projectId":"9901",
        "issueIid":7
    }))
    .map_err(|error| std::io::Error::other(format!("invalid issue fixture: {error:?}")))?;
    sqlx::query(
        "INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) VALUES ($1::uuid, 'local', $2, now(), now()) ON CONFLICT (org_id) DO UPDATE SET config=EXCLUDED.config, updated_at=EXCLUDED.updated_at",
    )
    .bind("71000000-0000-4000-8000-000000000007")
    .bind(json!({"gitlab":{"enabled":true,"sourceIds":[source_id.clone()]}}))
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_source_subscriptions (id, org_id, integration_id, source_id, factory_project_id, created_at, updated_at) VALUES ($1::uuid, 'local', 'gitlab', $2, $3, now(), now())",
    )
    .bind(ISSUE_SUBSCRIPTION)
    .bind(&source_id)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;

    let path = format!("/web/gitlab/issues/{issue_id}?factoryProjectId={PROJECT}");
    let (status, issue) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{issue}");
    assert_eq!(issue["id"], "7");
    assert_eq!(issue["identifier"], "group/zeta#7");
    assert_eq!(issue["title"], "Fixture issue");
    assert_eq!(issue["assignee"], "Ada Maintainer");
    assert_eq!(issue["description"], "Reproduce the failure");
    assert_eq!(
        issue["comments"],
        json!([{
            "author":"Reviewer",
            "body":"User-visible note",
            "createdAt":"2026-02-03T00:00:00Z"
        }])
    );
    Ok(())
}

async fn link_merge_request_repository(fx: &Fixture, host: &str) -> TestResult {
    insert_project(&fx.pool, PROJECT).await?;

    sqlx::query(
        "INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) VALUES ($1::uuid, 'gitlab', 'local', 'local', 'direct', 'Fixture GitLab', 'GitLab', $2, now())",
    )
    .bind(INSTALLATION)
    .bind(json!({"host":host,"connection":{"type":"oauth","accessToken":"fixture-oauth-token"}}))
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_repositories (id, installation_id, external_id, slug, provider_metadata, created_at, updated_at) VALUES ($1::uuid, $2, '9901', 'group/zeta', '{}', now(), now())",
    )
    .bind(REPOSITORY)
    .bind(INSTALLATION)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) VALUES ($1::uuid, $2, 'gitlab', $3, 'local', now())",
    )
    .bind(CONNECTION)
    .bind(PROJECT)
    .bind(INSTALLATION)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories (id, connection_id, repository_id, created_at, updated_at) VALUES ($1::uuid, $2, $3, now(), now())",
    )
    .bind(PROJECT_REPOSITORY)
    .bind(CONNECTION)
    .bind(REPOSITORY)
    .execute(&fx.pool)
    .await?;

    Ok(())
}

#[tokio::test]
async fn gitlab_merge_request_detail_uses_the_linked_project_repository() -> TestResult {
    let fx = fixture().await?;
    let upstream = GitLabServer::start().await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    let path =
        format!("/web/gitlab/projects/{PROJECT_REPOSITORY}/prs/8?factoryProjectId={PROJECT}");
    let (status, merge_request) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{merge_request}");
    assert_eq!(merge_request["number"], 8);
    assert_eq!(merge_request["title"], "Fixture merge request");
    assert_eq!(merge_request["author"], "Merge Author");
    assert_eq!(merge_request["assignees"], json!(["assignee"]));
    assert_eq!(merge_request["requestedReviewers"], json!(["reviewer"]));
    assert_eq!(merge_request["baseBranch"], "trunk");
    assert_eq!(merge_request["headBranch"], "feature/evidence");
    assert_eq!(merge_request["description"], "  Review this change  ");
    Ok(())
}

#[path = "gitlab-actions.rs"]
mod actions;

#[tokio::test]
async fn gitlab_subscriptions_project_only_matching_thread_rows() -> TestResult {
    let fx = fixture().await?;
    let upstream = GitLabServer::start().await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    sqlx::query(
        "INSERT INTO integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at) VALUES ($1::uuid, 'gitlab', 'local', 'mr:9901:8', 'gitlab-evidence-session', 'gitlab-evidence-resource', 'gitlab-evidence-thread', 'active', $2, '2026-02-05T12:34:56Z', '2026-02-06T12:00:00Z'), ($3::uuid, 'gitlab', 'local', 'mr:9901:9', 'gitlab-evidence-session', 'gitlab-evidence-resource', 'another-thread', 'closed', $4, '2026-02-05T12:34:56Z', '2026-02-07T12:00:00Z'), ($5::uuid, 'gitlab', 'another-org', 'mr:9901:10', 'gitlab-evidence-session', 'gitlab-evidence-resource', 'gitlab-evidence-thread', 'active', $6, '2026-02-05T12:34:56Z', '2026-02-08T12:00:00Z')",
    )
    .bind("71000000-0000-4000-8000-000000000008")
    .bind(json!({"projectPath":"group/zeta","host":upstream.host()?,"changeRequestId":8}))
    .bind("71000000-0000-4000-8000-000000000009")
    .bind(json!({"projectPath":"group/zeta","host":upstream.host()?,"changeRequestId":9}))
    .bind("71000000-0000-4000-8000-000000000010")
    .bind(json!({"projectPath":"other/repo","host":upstream.host()?,"changeRequestId":10}))
    .execute(&fx.pool)
    .await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/web/gitlab/subscriptions?sessionId=gitlab-evidence-session&threadId=gitlab-evidence-thread",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["subscriptions"],
        json!([{
            "id":"71000000-0000-4000-8000-000000000008",
            "repoFullName":"group/zeta",
            "pullRequestNumber":8,
            "status":"active",
            "updatedAt":"2026-02-06T12:00:00.000Z",
            "url":format!("https://{}/group/zeta/-/merge_requests/8", upstream.host()?)
        }])
    );
    Ok(())
}
