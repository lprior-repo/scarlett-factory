use axum::Extension;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use scarlett_runtime::github::rest::encode_path_segment;
use serde_json::{Value, json};

use super::super::{ProjectReads, factory_request_auth, factory_request_gate};
use super::{internal_error, native_json};

#[cfg(target_os = "linux")]
#[path = "factory-github-project-git.rs"]
pub(super) mod git;

const PROJECT_REPOSITORY_SQL: &str = "SELECT ci.external_id AS installation_id, r.slug, \
    r.external_id, r.id::text AS repository_id, c.factory_project_id AS project_id, \
    COALESCE(pr.branch, r.default_branch) AS default_branch \
    FROM factory_project_repositories pr \
    JOIN factory_project_source_control_connections c \
      ON c.id::text = pr.connection_id AND c.integration_id = 'github' \
    JOIN factory_projects p ON p.id::text = c.factory_project_id AND p.org_id = $1 \
    JOIN source_control_repositories r ON r.id::text = pr.repository_id \
    JOIN source_control_installations ci ON ci.id::text = c.installation_id \
      AND ci.org_id = p.org_id AND ci.integration_id = 'github' \
    JOIN source_control_installations ri ON ri.id::text = r.installation_id \
      AND ri.org_id = p.org_id AND ri.integration_id = 'github' AND ri.id = ci.id \
    WHERE pr.id::text = $2";

#[derive(sqlx::FromRow)]
struct ProjectRepository {
    installation_id: String,
    slug: String,
    repository_id: String,
    project_id: String,
    external_id: String,
    default_branch: String,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return factory_request_gate::not_found(&request);
    }
    if storage.github_app.is_none() && storage.github_token.is_none() {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"github_not_configured"}),
            request.headers(),
        );
    }
    let Ok(auth) = factory_request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let Some((project_repository_id, kind, number)) = route_parts(request.uri().path()) else {
        return factory_request_gate::not_found(&request);
    };
    let repository =
        match project_repository(&storage.pool, &auth.org_id, &project_repository_id).await {
            Ok(Some(repository)) => repository,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Project repository not found"}),
                    request.headers(),
                );
            }
            Err(error) => {
                tracing::error!(%error, "GitHub project repository lookup failed");
                return internal_error(request.headers());
            }
        };
    let number = match positive_number(number) {
        Some(number) => number,
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_number"}),
                request.headers(),
            );
        }
    };
    let installation_id = match repository.installation_id.parse::<f64>() {
        Ok(installation_id) if installation_id.is_finite() && installation_id > 0.0 => {
            installation_id
        }
        _ => {
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"github_fetch_failed","message":"GitHub installation metadata is invalid."}),
                request.headers(),
            );
        }
    };
    let Some((owner, repo)) = split_repository(&repository.slug) else {
        return native_json(
            StatusCode::BAD_GATEWAY,
            json!({"error":"github_fetch_failed","message":"GitHub repository metadata is invalid."}),
            request.headers(),
        );
    };
    let resource = match kind {
        ResourceKind::Issue => "issues",
        ResourceKind::PullRequest => "pulls",
    };
    let path = format!(
        "/repos/{}/{}/{resource}/{number}",
        encode_path_segment(owner),
        encode_path_segment(repo)
    );
    let response = fetch_detail(&storage, installation_id, &path, kind).await;
    let (status, body) = match response {
        Ok(Some(body)) => (StatusCode::OK, body),
        Ok(None) => {
            let error = match kind {
                ResourceKind::Issue => "issue_not_found",
                ResourceKind::PullRequest => "pull_request_not_found",
            };
            (StatusCode::NOT_FOUND, json!({"error":error}))
        }
        Err(message) => (
            StatusCode::BAD_GATEWAY,
            json!({"error":"github_fetch_failed","message":message}),
        ),
    };
    let response = native_json(status, body, request.headers());
    if request.method() == Method::HEAD {
        without_body(response)
    } else {
        response
    }
}

#[derive(Clone, Copy)]
enum ResourceKind {
    Issue,
    PullRequest,
}

fn route_parts(path: &str) -> Option<(String, ResourceKind, &str)> {
    let mut segments = path.strip_prefix("/web/github/projects/")?.split('/');
    let id = decode_segment(segments.next()?)?;
    let kind = match segments.next()? {
        "issues" => ResourceKind::Issue,
        "prs" => ResourceKind::PullRequest,
        _ => return None,
    };
    let number = segments.next()?;
    segments.next().is_none().then_some((id, kind, number))
}

fn decode_segment(segment: &str) -> Option<String> {
    let decoded = crate::units::hono_decode_component(segment);
    (!decoded.is_empty()).then(|| decoded.into_owned())
}

fn positive_number(raw: &str) -> Option<u64> {
    let decoded = crate::units::hono_decode_component(raw);
    let raw = decoded.as_ref();
    if raw.is_empty() || raw.len() > 10 || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = raw.parse::<u64>().ok()?;
    (number > 0).then_some(number)
}

fn split_repository(slug: &str) -> Option<(&str, &str)> {
    let (owner, repo) = slug.split_once('/')?;
    (!matches!(owner, "" | "." | "..") && !matches!(repo, "" | "." | "..") && !repo.contains('/'))
        .then_some((owner, repo))
}

async fn project_repository(
    pool: &sqlx::PgPool,
    org_id: &str,
    project_repository_id: &str,
) -> Result<Option<ProjectRepository>, sqlx::Error> {
    sqlx::query_as::<_, ProjectRepository>(PROJECT_REPOSITORY_SQL)
        .bind(org_id)
        .bind(project_repository_id)
        .fetch_optional(pool)
        .await
}

async fn fetch_detail(
    storage: &ProjectReads,
    installation_id: f64,
    path: &str,
    kind: ResourceKind,
) -> Result<Option<Value>, String> {
    let Some(response) = storage.github_get(installation_id, path).await else {
        return Err("GitHub request failed".to_owned());
    };
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!("GitHub returned HTTP {}", response.status()));
    }
    let mut body: Value = response
        .json()
        .await
        .map_err(|_| "GitHub response could not be decoded".to_owned())?;
    match kind {
        ResourceKind::Issue
            if body
                .get("pull_request")
                .is_some_and(|value| !value.is_null()) =>
        {
            Ok(None)
        }
        ResourceKind::Issue => Ok(Some(issue_projection(&mut body))),
        ResourceKind::PullRequest => Ok(Some(pull_projection(&mut body))),
    }
}

fn issue_projection(issue: &mut Value) -> Value {
    let number = issue.get("number").and_then(Value::as_u64);
    let comments = issue.get("comments").and_then(Value::as_u64).unwrap_or(0);
    let title = take_value(issue, "title");
    let url = take_value(issue, "html_url");
    let author = login(take_value(issue, "user"));
    let assignee = login(take_value(issue, "assignee"));
    let labels = issue_labels(take_value(issue, "labels"));
    let created_at = take_value(issue, "created_at");
    let updated_at = take_value(issue, "updated_at");
    let description = nonblank_body(take_value(issue, "body"));
    project_fields([
        ("number", number.map_or(Value::Null, Value::from)),
        ("title", title),
        ("url", url),
        ("author", author),
        ("assignee", assignee),
        ("labels", labels),
        ("comments", Value::from(comments)),
        ("createdAt", created_at),
        ("updatedAt", updated_at),
        ("description", description),
    ])
}

fn pull_projection(pull: &mut Value) -> Value {
    let number = pull.get("number").and_then(Value::as_u64);
    let title = take_value(pull, "title");
    let url = take_value(pull, "html_url");
    let author = login(take_value(pull, "user"));
    let assignees = logins(take_value(pull, "assignees"));
    let requested_reviewers = logins(take_value(pull, "requested_reviewers"));
    let mut base = take_value(pull, "base");
    let base_branch = take_value(&mut base, "ref");
    let mut head = take_value(pull, "head");
    let head_branch = take_value(&mut head, "ref");
    let created_at = take_value(pull, "created_at");
    let updated_at = take_value(pull, "updated_at");
    let description = nonblank_body(take_value(pull, "body"));
    project_fields([
        ("number", number.map_or(Value::Null, Value::from)),
        ("title", title),
        ("url", url),
        ("author", author),
        ("assignees", assignees),
        ("requestedReviewers", requested_reviewers),
        ("baseBranch", base_branch),
        ("headBranch", head_branch),
        ("createdAt", created_at),
        ("updatedAt", updated_at),
        ("description", description),
    ])
}

fn project_fields(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

pub(super) fn take_value(value: &mut Value, key: &str) -> Value {
    value
        .as_object_mut()
        .and_then(|fields| fields.swap_remove(key))
        .unwrap_or(Value::Null)
}

fn login(mut user: Value) -> Value {
    take_value(&mut user, "login")
}

fn logins(users: Value) -> Value {
    let users = match users {
        Value::Array(users) => users,
        _ => return Value::Array(Vec::new()),
    };
    Value::Array(
        users
            .into_iter()
            .filter_map(|mut user| match take_value(&mut user, "login") {
                Value::String(name) if !name.is_empty() => Some(Value::String(name)),
                _ => None,
            })
            .collect(),
    )
}

fn issue_labels(labels: Value) -> Value {
    let labels = match labels {
        Value::Array(labels) => labels,
        _ => return Value::Array(Vec::new()),
    };
    Value::Array(
        labels
            .into_iter()
            .filter_map(|mut label| {
                let name = match label {
                    Value::String(name) => name,
                    _ => match take_value(&mut label, "name") {
                        Value::String(name) => name,
                        _ => return None,
                    },
                };
                (!name.is_empty()).then_some(Value::String(name))
            })
            .collect(),
    )
}

fn nonblank_body(body: Value) -> Value {
    match body {
        Value::String(body) if !body.trim().is_empty() => Value::String(body),
        _ => Value::Null,
    }
}

fn without_body(mut response: Response) -> Response {
    *response.body_mut() = axum::body::Body::empty();
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::Original;
    use axum::{Json, Router, body, response::IntoResponse};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::{error::Error, sync::Arc};
    use tokio::{
        net::TcpListener,
        sync::{Notify, oneshot, watch},
    };
    use tower::ServiceExt;

    const LINK: &str = "5c000000-0000-4000-8000-0000000000e1";
    const FOREIGN_LINK: &str = "5c000000-0000-4000-8000-0000000000e4";

    async fn fake_github(request: Request) -> Response {
        if request
            .headers()
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            != Some("Bearer fixture-token")
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        match request.uri().path() {
            "/repos/acme/alpha/issues/17" => {
                Json(json!({"number":17,"title":"Linked issue"})).into_response()
            }
            "/repos/acme/alpha/pulls/18" => {
                Json(json!({"number":18,"title":"Linked pull","head":{"ref":"fix"}}))
                    .into_response()
            }
            "/repos/acme/alpha/issues/18" => {
                Json(json!({"number":18,"pull_request":{}})).into_response()
            }
            "/repos/acme/alpha/pulls/99" => StatusCode::NOT_FOUND.into_response(),
            _ => StatusCode::FORBIDDEN.into_response(),
        }
    }

    async fn route_request(
        router: &Router,
        link: &str,
        suffix: &str,
        host: &str,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let request = Request::builder()
            .uri(format!(
                "/web/{}/projects/{link}/{suffix}",
                if suffix == "sessions" {
                    "source-control"
                } else {
                    "github"
                }
            ))
            .header("host", host)
            .body(body::Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let body = body::to_bytes(response.into_body(), 65_536).await?;
        Ok((status, serde_json::from_slice(&body)?))
    }

    async fn assert_token_routes(router: &Router) -> Result<(), Box<dyn Error>> {
        let issue = route_request(router, LINK, "issues/17", "localhost").await?;
        assert_eq!(issue.0, StatusCode::OK);
        assert_eq!(issue.1["title"], "Linked issue");
        let pull = route_request(router, LINK, "prs/18", "localhost").await?;
        assert_eq!(pull.0, StatusCode::OK);
        assert_eq!(pull.1["headBranch"], "fix");
        for (link, suffix, host, status, error) in [
            (
                LINK,
                "issues/18",
                "localhost",
                StatusCode::NOT_FOUND,
                "issue_not_found",
            ),
            (
                LINK,
                "prs/99",
                "localhost",
                StatusCode::NOT_FOUND,
                "pull_request_not_found",
            ),
            (
                LINK,
                "issues/0",
                "localhost",
                StatusCode::BAD_REQUEST,
                "invalid_number",
            ),
            (
                LINK,
                "issues/17",
                "example.com",
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            ),
            (
                FOREIGN_LINK,
                "issues/17",
                "localhost",
                StatusCode::NOT_FOUND,
                "Project repository not found",
            ),
        ] {
            assert_eq!(
                route_request(router, link, suffix, host).await?,
                (status, json!({"error": error})),
                "{link}/{suffix}"
            );
        }
        let refused = route_request(router, LINK, "issues/98", "localhost").await?;
        assert_eq!(refused.0, StatusCode::BAD_GATEWAY);
        assert_eq!(refused.1["error"], "github_fetch_failed");
        Ok(())
    }

    async fn assert_source_control_sessions(router: &Router) -> Result<(), Box<dyn Error>> {
        let existing = route_request(router, LINK, "sessions", "localhost").await?;
        assert_eq!(existing.0, StatusCode::OK);
        assert_eq!(
            existing.1["sessions"][0]["sessionId"],
            "sc-fixture-session-local"
        );
        let denied = route_request(router, FOREIGN_LINK, "sessions", "localhost").await?;
        assert_eq!(denied.0, StatusCode::NOT_FOUND);
        assert_eq!(denied.1["error"], "Project repository not found");
        let id = "5c000000-0000-4000-8000-000000000777";
        for _ in 0..2 {
            let post = Request::builder()
                .method(Method::POST)
                .uri(format!("/web/source-control/projects/{LINK}/sessions"))
                .header("host", "localhost")
                .header("content-type", "application/json")
                .body(body::Body::from(
                    json!({"sessionId":id,"title":"New session"}).to_string(),
                ))?;
            let response = router.clone().oneshot(post).await?;
            let status = response.status();
            let payload: Value =
                serde_json::from_slice(&body::to_bytes(response.into_body(), 65_536).await?)?;
            assert_eq!(status, StatusCode::OK, "{payload}");
            assert_eq!(payload["session"]["sessionId"], id);
            assert_eq!(payload["session"]["baseBranch"], "main");
        }
        let (status, listed) = route_request(router, LINK, "sessions", "localhost").await?;
        assert_eq!(status, StatusCode::OK);
        let rows = listed["sessions"]
            .as_array()
            .ok_or("missing session list")?;
        assert_eq!(
            rows.iter()
                .filter(|row| row["sessionId"] == id && row["title"] == "New session")
                .count(),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn token_credentials_read_issue_and_pull_details_via_the_linked_repository()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply(include_str!(
            "../../../../rust/parity/sql/web-project-source-control-fixtures.sql"
        ))
        .await?;
        sqlx::query("INSERT INTO factory_project_repositories (id, connection_id, repository_id, position, in_environment, created_at, updated_at) VALUES ($1::uuid, '5c000000-0000-4000-8000-0000000000d3', '5c000000-0000-4000-8000-0000000000b4', 1, true, now(), now())")
            .bind(FOREIGN_LINK).execute(&storage.pool).await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        storage.integrations = &["github"];
        storage.github_token = Some(Arc::new(
            crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(
                listener.local_addr()?,
            )?,
        ));
        let (_stop, stopped) = watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
        let router = super::super::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            Original::Disabled,
            runtime,
        );
        let (shutdown, closed) = oneshot::channel();
        let upstream = axum::serve(listener, Router::new().fallback(fake_github))
            .with_graceful_shutdown(async {
                if closed.await.is_err() {
                    tracing::debug!("GitHub fixture dropped");
                }
            });
        let (server, scenario) = tokio::join!(upstream, async {
            let result = async {
                assert_token_routes(&router).await?;
                assert_source_control_sessions(&router).await
            }
            .await;
            shutdown
                .send(())
                .map_err(|()| "GitHub fixture already stopped")?;
            result
        });
        scenario?;
        server?;
        db.stop().await?;
        Ok(())
    }

    #[tokio::test]
    async fn repository_read_is_scoped_to_tenant_and_integration()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = sqlx::PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        db.apply(include_str!(
            "../../../../rust/parity/sql/web-project-source-control-fixtures.sql"
        ))
        .await?;
        let repo = "5c000000-0000-4000-8000-0000000000e1";
        let gitlab = "5c000000-0000-4000-8000-0000000000e2";
        let row = project_repository(&pool, "local", repo)
            .await?
            .ok_or("linked GitHub repository missing")?;
        assert_eq!(row.slug, "acme/alpha");
        assert_eq!(row.installation_id, "9001");
        assert!(
            project_repository(&pool, "other-org", repo)
                .await?
                .is_none()
        );
        assert!(project_repository(&pool, "local", gitlab).await?.is_none());
        sqlx::query("UPDATE factory_project_repositories SET repository_id = '5c000000-0000-4000-8000-0000000000b4' WHERE id = $1::uuid")
            .bind(repo).execute(&pool).await?;
        assert!(project_repository(&pool, "local", repo).await?.is_none());
        Ok(())
    }

    #[test]
    fn route_mapping_uses_project_repository_uuid_and_rejects_bad_numbers() {
        assert_eq!(
            route_parts("/web/github/projects/abc/issues/17")
                .map(|(_, kind, n)| (matches!(kind, ResourceKind::Issue), n)),
            Some((true, "17"))
        );
        assert_eq!(positive_number("17"), Some(17));
        assert_eq!(positive_number("0"), None);
        assert_eq!(positive_number("00017"), Some(17));
        assert_eq!(positive_number("12345678901"), None);
        assert_eq!(split_repository("acme/.."), None);
        assert_eq!(split_repository("./alpha"), None);
    }

    #[test]
    fn issue_projection_matches_route_response_fields() {
        let mut issue = json!({"number":5,"title":"bug","html_url":"https://github.com/o/r/issues/5","user":{"login":"alice"},"assignee":{"login":"bob"},"labels":[{"name":"urgent"},"help wanted"],"comments":2,"created_at":"created","updated_at":"updated","body":" details "});
        assert_eq!(
            issue_projection(&mut issue),
            json!({"number":5,"title":"bug","url":"https://github.com/o/r/issues/5","author":"alice","assignee":"bob","labels":["urgent","help wanted"],"comments":2,"createdAt":"created","updatedAt":"updated","description":" details "})
        );
        let mut blank_issue = json!({"body":"  "});
        assert_eq!(
            issue_projection(&mut blank_issue)["description"],
            Value::Null
        );
    }

    #[test]
    fn pull_request_projection_matches_route_response_fields() {
        let mut pull = json!({"number":9,"title":"feature","html_url":"https://github.com/o/r/pull/9","user":{"login":"dave"},"assignees":[{"login":"alice"},{}],"requested_reviewers":[{"login":"bob"}],"base":{"ref":"main"},"head":{"ref":"topic"},"created_at":"created","updated_at":"updated","body":"change"});
        assert_eq!(
            pull_projection(&mut pull),
            json!({"number":9,"title":"feature","url":"https://github.com/o/r/pull/9","author":"dave","assignees":["alice"],"requestedReviewers":["bob"],"baseBranch":"main","headBranch":"topic","createdAt":"created","updatedAt":"updated","description":"change"})
        );
    }
}
