use std::collections::HashSet;

use axum::Extension;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};

use super::{ProjectReads, factory_js_text, internal_error, native_json};

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let Ok(auth) = super::factory_request_auth::resolve_request_auth(&request) else {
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
        "SELECT id::text, external_id FROM source_control_installations WHERE integration_id='github' AND org_id=$1",
    ).bind(&auth.org_id).fetch_all(&storage.pool).await else {
        return internal_error(headers);
    };
    let mut seen = HashSet::new();
    let mut repos = Vec::new();
    for (id, external) in installs {
        let installation = factory_js_text::js_number(Some(&external));
        let Some(rows) = list(&storage, &auth.org_id, &id, installation).await else {
            return internal_error(headers);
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

async fn list(
    storage: &ProjectReads,
    org: &str,
    id: &str,
    installation: f64,
) -> Option<Vec<Value>> {
    let mut rows = Vec::new();
    let mut page = 1u32;
    loop {
        let path = if storage.github_token.is_some() {
            "/user/repos?per_page=100&affiliation=owner%2Ccollaborator%2Corganization_member&sort=pushed"
        } else {
            "/installation/repositories?per_page=100"
        };
        let response = storage
            .github_get(installation, &format!("{path}&page={page}"))
            .await?;
        match response.status() {
            StatusCode::FORBIDDEN => return Some(Vec::new()),
            StatusCode::NOT_FOUND => {
                sqlx::query("DELETE FROM source_control_installations WHERE org_id=$1 AND integration_id='github' AND id=$2::uuid")
                    .bind(org).bind(id).execute(&storage.pool).await.ok()?;
                return Some(Vec::new());
            }
            status if !status.is_success() => return None,
            _ => {}
        }
        let next = response
            .headers()
            .get("link")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|v| v.contains("rel=\"next\""));
        let mut body: Value = serde_json::from_slice(&response.bytes().await.ok()?).ok()?;
        let entries = if storage.github_token.is_some() {
            &mut body
        } else {
            &mut body["repositories"]
        };
        rows.append(entries.as_array_mut()?);
        if !next {
            return Some(rows);
        }
        page = page.checked_add(1)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_listing_matches_captured_token_search_and_pagination() {
        let captured: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/github-repositories.json"
        ))
        .expect("captured GitHub responses");
        let rows = vec![
            json!({"id":100,"name":"repo-two","full_name":"octo/repo-two","owner":{"login":"octo"},"default_branch":"main","private":false,"pushed_at":"2026-01-02T00:00:00Z"}),
            json!({"id":99,"name":"repo","full_name":"octo/repo","owner":{"login":"octo"},"default_branch":"main","private":true,"pushed_at":"2026-01-01T00:00:00Z"}),
        ];
        let listed =
            |rows, q, limit| Value::Array(summaries(rows, "UUID", "99", q, limit).collect());
        assert_eq!(listed(rows.clone(), "", None), captured[1]);
        assert_eq!(
            listed(rows.into_iter().rev().collect(), "repo", Some(1)),
            captured[0]
        );
    }
}
