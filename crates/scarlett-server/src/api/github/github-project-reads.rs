use axum::Extension;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use scarlett_runtime::github::rest::encode_path_segment;
use serde_json::{Value, json};

use super::super::{ProjectReads, request_auth, request_gate};
use super::{internal_error, native_json};
use super::github_collaborator::{has_next_page, rate_limited, read_json};

#[cfg(target_os = "linux")]
#[path = "github-project-git.rs"]
pub(super) mod git;

const PROJECT_REPOSITORY_SQL: &str = "SELECT ci.external_id AS installation_id, r.slug, \
    r.external_id, r.id::text AS repository_id, c.factory_project_id AS project_id, \
    COALESCE(pr.branch, r.default_branch) AS default_branch, c.id::text AS connection_id, ci.id::text AS installation_row \
    FROM factory_project_repositories pr \
    JOIN factory_project_source_control_connections c \
      ON c.id::text = pr.connection_id AND c.integration_id = $3 \
    JOIN projects p ON p.id::text = c.factory_project_id AND p.org_id = $1 \
    JOIN source_control_repositories r ON r.id::text = pr.repository_id \
    JOIN source_control_installations ci ON ci.id::text = c.installation_id \
      AND ci.org_id = p.org_id AND ci.integration_id = c.integration_id \
    JOIN source_control_installations ri ON ri.id::text = r.installation_id \
      AND ri.org_id = p.org_id AND ri.integration_id = c.integration_id AND ri.id = ci.id \
    WHERE pr.id::text = $2";

#[derive(sqlx::FromRow)]
struct ProjectRepository {
    installation_id: String,
    slug: String,
    repository_id: String,
    project_id: String,
    external_id: String,
    default_branch: String,
    connection_id: String,
    installation_row: String,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return request_gate::not_found(&request);
    }
    let Ok(auth) = request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    if storage.github_app.is_none() && storage.github_token.is_none() {
        match super::github_pat::stored_token(&storage, &auth.org_id, false).await {
            Ok(Some(_)) => (),
            Ok(None) => return native_json(StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"github_not_configured"}), request.headers()),
            Err(_) => return internal_error(request.headers()),
        }
    }
    let Some((project_repository_id, kind, number)) = route_parts(request.uri().path()) else {
        return request_gate::not_found(&request);
    };
    let repository =
        match project_repository(&storage.pool, &auth.org_id, &project_repository_id, "github").await {
            Ok(Some(repository)) if auth.project_id.is_none_or(|id| repository.project_id == id.to_string()) => repository,
            Ok(_) => {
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
    let include_checks = matches!(kind, ResourceKind::PullRequest)
        && url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
            .any(|(key, value)| key == "include" && value == "checkRuns");
    let response = fetch_detail(&storage, &auth.org_id, installation_id, &path, kind).await;
    let response = match response {
        Ok(Some(mut body)) if include_checks => {
            let sha = body.as_object_mut().and_then(|fields| fields.swap_remove("headSha"));
            match sha.and_then(|sha| sha.as_str().map(str::to_owned)) {
                Some(sha) => check_runs(&storage, &auth.org_id, installation_id, owner, repo, &sha).await
                    .map(|runs| { body["checkRuns"] = Value::Array(runs); Some(body) }),
                None => Err("GitHub pull request is missing its head commit".to_owned()),
            }
        }
        Ok(Some(mut body)) => {
            if let Some(fields) = body.as_object_mut() { fields.remove("headSha"); }
            Ok(Some(body))
        }
        other => other,
    };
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
    provider: &str,
) -> Result<Option<ProjectRepository>, sqlx::Error> {
    sqlx::query_as::<_, ProjectRepository>(PROJECT_REPOSITORY_SQL)
        .bind(org_id)
        .bind(project_repository_id)
        .bind(provider)
        .fetch_optional(pool)
        .await
}

async fn fetch_detail(
    storage: &ProjectReads,
    org: &str,
    installation_id: f64,
    path: &str,
    kind: ResourceKind,
) -> Result<Option<Value>, String> {
    let Some(response) = storage.github_get(org, installation_id, path).await else {
        return Err("GitHub request failed".to_owned());
    };
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!("GitHub returned HTTP {}", response.status()));
    }
    let mut body: Value = read_json(response).await
        .ok_or_else(|| "GitHub response could not be decoded".to_owned())?;
    match kind {
        ResourceKind::Issue
            if body
                .get("pull_request")
                .is_some_and(|value| !value.is_null()) =>
        {
            Ok(None)
        }
        ResourceKind::Issue => Ok(Some(issue_projection(&mut body))),
        ResourceKind::PullRequest => {
            let head_sha = body.pointer("/head/sha").cloned();
            let mut pull = pull_projection(&mut body);
            if let Some(sha) = head_sha { pull["headSha"] = sha; }
            Ok(Some(pull))
        }
    }
}

async fn check_runs(
    storage: &ProjectReads,
    org: &str,
    installation_id: f64,
    owner: &str,
    repo: &str,
    sha: &str,
) -> Result<Vec<Value>, String> {
    let failed = || "GitHub check runs could not be read".to_owned();
    if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(failed());
    }
    let path = format!("/repos/{}/{}/commits/{sha}/check-runs?per_page=100", encode_path_segment(owner), encode_path_segment(repo));
    let mut checks = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for page in 1..=10 {
        let response = storage.github_get(org, installation_id, &format!("{path}&page={page}"))
            .await.ok_or_else(failed)?;
        if rate_limited(&response) { return Err("GitHub check runs are rate limited".to_owned()); }
        if !response.status().is_success() { return Err(failed()); }
        let next = has_next_page(&response);
        let mut body: Value = read_json(response).await.ok_or_else(failed)?;
        let values = body["check_runs"].as_array_mut().filter(|items| items.len() <= 100)
            .ok_or_else(failed)?;
        for check in values {
            let id = check["id"].as_u64().filter(|n| *n != 0).ok_or_else(failed)?;
            if check["head_sha"].as_str().is_none_or(|head| !head.eq_ignore_ascii_case(sha)) {
                return Err(failed());
            }
            if seen.insert(id) {
                checks.push(json!({"id":id, "name":take_value(check,"name"),
                    "status":take_value(check,"status"), "conclusion":take_value(check,"conclusion")}));
            }
        }
        if !next { return Ok(checks); }
    }
    Err(failed())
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
