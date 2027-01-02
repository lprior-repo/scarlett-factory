use std::collections::HashSet;

use axum::Extension;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};

use super::{ProjectReads, factory_js_text, internal_error, native_json};
use super::github_collaborator::{GithubTokenAuth, has_next_page, rate_limited, read_json, send_read};

const MAX_INSTALLATIONS: usize = 64;
const MAX_REPOSITORY_PAGES: u32 = 50;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let Ok(auth) = super::request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    };
    let query = request.uri().query().unwrap_or_default();
    let param = |key: &str| {
        url::form_urlencoded::parse(query.as_bytes()).find_map(|(k, v)| (k == key).then_some(v))
    };
    let search = param("q")
        .unwrap_or_default()
        .trim_matches(factory_js_text::is_whitespace)
        .to_lowercase();
    let n = factory_js_text::js_number(param("limit").as_deref());
    let limit = (n > 0.0 && n.fract() == 0.0).then(|| n.min(100.0) as usize);
    let Ok(installs) = sqlx::query_as::<_, (String, String)>(
        "SELECT id::text, external_id FROM source_control_installations WHERE integration_id='github' AND org_id=$1 ORDER BY id LIMIT $2",
    ).bind(&auth.org_id).bind(65_i64).fetch_all(&storage.pool).await else {
        return internal_error(headers);
    };
    if installs.len() > MAX_INSTALLATIONS {
        return internal_error(headers);
    }
    let stored = match storage.stored_github_auth(&auth.org_id, false).await {
        Ok(stored) => stored,
        Err(_) => return internal_error(headers),
    };
    let pat = stored.as_ref().or(storage.github_token.as_deref());
    let mut seen = HashSet::new();
    let mut repos = Vec::new();
    for (id, external) in installs {
        let installation = factory_js_text::js_number(Some(&external));
        let rows = match list(&storage, pat, installation).await {
            Ok(rows) => rows,
            Err(InventoryError::RateLimited) => return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"github_rate_limited"}),
                headers,
            ),
            Err(InventoryError::Provider) => return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"github_fetch_failed"}),
                headers,
            ),
        };
        repos.extend(
            summaries(rows, &id, &external, &search, limit)
                .filter(|repo| seen.insert(repo["id"].as_u64())),
        );
    }
    if let Some(limit) = limit {
        repos.sort_by(|a, b| b["pushedAt"].as_str().cmp(&a["pushedAt"].as_str()));
        repos.truncate(limit);
    }
    native_json(StatusCode::OK, json!({"repos":repos}), headers)
}

fn summaries(
    mut rows: Vec<Value>,
    id: &str,
    external: &str,
    search: &str,
    limit: Option<usize>,
) -> impl Iterator<Item = Value> {
    if !search.is_empty() {
        rows.retain(|r| {
            r["full_name"]
                .as_str()
                .is_some_and(|name| name.to_lowercase().contains(search))
        });
    }
    if !search.is_empty() || limit.is_some() {
        rows.sort_by(|a, b| b["pushed_at"].as_str().cmp(&a["pushed_at"].as_str()));
    }
    let installation = external.parse::<u64>().ok();
    rows.into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .map(move |mut repo| {
            let id_value = super::github_project_reads::take_value(&mut repo, "id");
            let full_name = super::github_project_reads::take_value(&mut repo, "full_name");
            let name = super::github_project_reads::take_value(&mut repo, "name");
            let mut owner = super::github_project_reads::take_value(&mut repo, "owner");
            let owner = super::github_project_reads::take_value(&mut owner, "login");
            let private = super::github_project_reads::take_value(&mut repo, "private");
            let default_branch =
                super::github_project_reads::take_value(&mut repo, "default_branch");
            let pushed_at = super::github_project_reads::take_value(&mut repo, "pushed_at");
            json!({
                "id":id_value, "fullName":full_name, "name":name,
                "owner":owner, "private":private,
                "defaultBranch":default_branch, "pushedAt":pushed_at,
                "installationId":installation, "installationStorageId":id
            })
        })
}

enum InventoryError {
    RateLimited,
    Provider,
}

async fn list(storage: &ProjectReads, pat: Option<&GithubTokenAuth>, installation: f64) -> Result<Vec<Value>, InventoryError> {
    let mut rows = Vec::new();
    let path = if pat.is_some() {
        "/user/repos?per_page=100&affiliation=owner%2Ccollaborator%2Corganization_member&sort=pushed"
    } else {
        "/installation/repositories?per_page=100"
    };
    for page in 1..=MAX_REPOSITORY_PAGES {
        let path = format!("{path}&page={page}");
        let response = match pat {
            Some(token) => send_read(token.get(&path)).await.ok(),
            None => storage.github_app.as_ref().ok_or(InventoryError::Provider)?
                .installation_response(installation, &path).await,
        }.ok_or(InventoryError::Provider)?;
        if rate_limited(&response) {
            return Err(InventoryError::RateLimited);
        }
        if !response.status().is_success() {
            return Err(InventoryError::Provider);
        }
        let next = has_next_page(&response);
        let mut body: Value = read_json(response).await.ok_or(InventoryError::Provider)?;
        let entries = if pat.is_some() { &mut body } else { &mut body["repositories"] };
        let entries = entries.as_array_mut().filter(|rows| rows.len() <= 100)
            .ok_or(InventoryError::Provider)?;
        rows.append(entries);
        if !next {
            return Ok(rows);
        }
    }
    Err(InventoryError::Provider)
}
