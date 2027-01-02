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

async fn read_project_route(router: &Router, path: &str) -> TestResult<(StatusCode, Value)> {
    let (status, _, bytes) = raw_project(router, Method::GET, path, Some(PROJECT), None).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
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
    let (status, issue) = read_project_route(&router, &path).await?;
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

const OAUTH_CHILD: &str = "SCARLETT_GITLAB_OAUTH_MOUNTED_CHILD";
const OAUTH_REDIRECT: &str = "http://localhost/auth/gitlab/callback";

async fn oauth_project_request(request: axum::extract::Request) -> (StatusCode, axum::Json<Value>) {
    let authorization = request.headers().get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    let response = match (request.method().as_str(), request.uri().path(), authorization) {
        ("GET", "/api/v4/user", Some("Bearer fixture-approved")) => json!({"username":"owner"}),
        ("GET", "/api/v4/user", Some("Bearer fixture-replacement")) => json!({"username":"replacement"}),
        ("GET", "/api/v4/projects/9901/merge_requests/8", Some("Bearer fixture-approved")) =>
            json!({"iid":8,"title":"Approved credential used","web_url":"https://gitlab.example/group/zeta/-/merge_requests/8"}),
        _ => return (StatusCode::UNAUTHORIZED, axum::Json(json!({}))),
    };
    (StatusCode::OK, axum::Json(response))
}

async fn oauth_exchange(headers: HeaderMap, body: String) -> Result<axum::Json<Value>, StatusCode> {
    if headers.get(header::CONTENT_TYPE).is_none_or(|value| value != "application/x-www-form-urlencoded") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let fields: std::collections::BTreeMap<_, _> = form_urlencoded::parse(body.as_bytes()).collect();
    let field = |key: &str| fields.get(key).map(|value| value.as_ref());
    if fields.len() != 5 || field("client_id") != Some("fixture-client")
        || field("client_secret") != Some("fixture-secret") || field("redirect_uri") != Some(OAUTH_REDIRECT)
        || field("grant_type") != Some("authorization_code")
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let token = match field("code") {
        Some("approved") => "fixture-approved",
        Some("replacement") => "fixture-replacement",
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    Ok(axum::Json(json!({"access_token":token,"refresh_token":"fixture-refresh","expires_in":3600,"token_type":"Bearer"})))
}

async fn oauth_callback_path(router: &Router, code: &str) -> TestResult<String> {
    let (status, headers, _) = raw(router, Method::GET, "/auth/gitlab/connect", None).await?;
    assert_eq!(status, StatusCode::FOUND);
    let url = url::Url::parse(headers[header::LOCATION].to_str()?)?;
    assert_eq!(url.path(), "/oauth/authorize");
    let state = url.query_pairs().find_map(|(key, value)| (key == "state").then(|| value.into_owned()))
        .ok_or("GitLab authorization state missing")?;
    Ok(format!("/auth/gitlab/callback?state={state}&code={code}"))
}

async fn authorize(router: &Router, code: &str) -> TestResult {
    let path = oauth_callback_path(router, code).await?;
    let (status, headers, _) = raw(router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(headers[header::LOCATION], "/?gitlab=connected");
    assert_eq!(send(router, Method::GET, &path, None).await?, (StatusCode::BAD_REQUEST, json!({"error":"invalid_or_expired_gitlab_oauth_state"})));
    Ok(())
}

#[tokio::test]
async fn live_gitlab_oauth_activation_replacement_and_disconnect_are_project_bound() -> TestResult {
    if let Some(base) = std::env::var_os(OAUTH_CHILD) {
        return check_oauth_lifecycle(base.to_str().ok_or("invalid GitLab fixture address")?).await;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new().route("/oauth/token", axum::routing::post(oauth_exchange)).fallback(oauth_project_request);
    let task = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    let upstream = GitLabServer { base_url: format!("http://{address}"), task };
    let (_, module) = module_path!().split_once("::").ok_or("missing test module")?;
    let test = format!("{module}::live_gitlab_oauth_activation_replacement_and_disconnect_are_project_bound");
    let output = timeout(Duration::from_secs(60), tokio::process::Command::new(std::env::current_exe()?)
        .args(["--exact", &test]).env_clear()
        .env("PATH", std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?)
        .env(OAUTH_CHILD, &upstream.base_url).env("GITLAB_BASE_URL", &upstream.base_url)
        .env("GITLAB_OAUTH_CLIENT_ID", "fixture-client").env("GITLAB_OAUTH_CLIENT_SECRET", "fixture-secret")
        .kill_on_drop(true).output()).await??;
    assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}", String::from_utf8_lossy(&output.stdout));
    Ok(())
}

async fn check_oauth_lifecycle(base: &str) -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &["gitlab"]);
    let host = url::Url::parse(base)?;
    let host = &host[url::Position::BeforeHost..url::Position::AfterPort];
    link_merge_request_repository(&fx, host).await?;
    let path = format!("/web/gitlab/projects/{PROJECT_REPOSITORY}/prs/8?factoryProjectId={PROJECT}");
    let test = "/auth/gitlab/test";
    assert_eq!(send(&router, Method::POST, test, None).await?.0, StatusCode::NOT_FOUND);
    authorize(&router, "approved").await?;
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM integration_connections WHERE integration_id='gitlab' AND org_id='local'")
        .fetch_one(&fx.pool).await?;
    sqlx::query("UPDATE source_control_installations SET external_id = $1, provider_metadata = provider_metadata::jsonb || jsonb_build_object('oauthConnectionId', $2::uuid) WHERE id = $3::uuid")
        .bind(format!("oauth:{id}")).bind(id).bind(INSTALLATION).execute(&fx.pool).await?;
    let (status, result) = read_project_route(&router, &path).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["title"], "Approved credential used");
    assert_eq!(send(&router, Method::POST, test, None).await?, (StatusCode::OK, json!({"connected":true})));
    authorize(&router, "replacement").await?;
    assert_eq!(read_project_route(&router, &path).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(send(&router, Method::POST, test, None).await?, (StatusCode::OK, json!({"connected":true})));
    let callback = oauth_callback_path(&router, "replacement").await?;
    assert_eq!(send(&router, Method::POST, "/auth/gitlab/disconnect", None).await?, (StatusCode::OK, json!({"connected":false})));
    assert_eq!(send(&router, Method::GET, &callback, None).await?, (StatusCode::BAD_REQUEST, json!({"error":"invalid_or_expired_gitlab_oauth_state"})));
    assert_eq!(send(&router, Method::POST, test, None).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(read_project_route(&router, &path).await?.0, StatusCode::SERVICE_UNAVAILABLE);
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
    let (status, merge_request) = read_project_route(&router, &path).await?;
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
