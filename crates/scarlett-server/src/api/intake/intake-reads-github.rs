use futures_util::{StreamExt as _, TryStreamExt as _};
use scarlett_runtime::github::js::{js_number_string, json_number};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgPool};

use super::{IntakeCaller, Page, ProjectReads, ordered};
use crate::units::github_collaborator::{has_next_page, read_json};

const PAGE_SIZE: usize = 30;
const MAX_PAGES: i64 = 100;
const MAX_SOURCES: usize = 200;
const REPOSITORIES: &str = "FROM source_control_repositories r
    JOIN source_control_installations i ON i.id::text=r.installation_id
    WHERE i.integration_id='github' AND i.org_id=$1
      AND ($2::text IS NULL OR EXISTS (
        SELECT 1 FROM factory_project_repositories pr
        JOIN factory_project_source_control_connections c ON c.id::text=pr.connection_id
        WHERE pr.repository_id=r.id::text AND c.installation_id=r.installation_id
          AND c.integration_id=i.integration_id AND c.factory_project_id=$2))";

pub(super) async fn list_sources(pool: &PgPool, caller: &IntakeCaller) -> Result<Vec<Map<String, Value>>, String> {
    let query = format!("SELECT r.id::text, r.slug, r.default_branch {REPOSITORIES} ORDER BY i.ctid, r.ctid LIMIT 2001");
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(&query)
        .bind(caller.org()).bind(caller.project()).fetch_all(pool).await
        .map_err(|error| error.to_string())?;
    if rows.len() > 2000 {
        return Err("GitHub repository catalog exceeds its limit".to_owned());
    }
    Ok(rows.into_iter().map(|(id, slug, default_branch)| ordered(&[
        ("id", Value::String(id)),
        ("name", Value::String(slug)),
        ("type", json!("repository")),
        ("metadata", json!({"defaultBranch":default_branch})),
    ])).collect())
}

#[derive(FromRow)]
pub(in crate::units) struct Repository {
    pub(in crate::units) id: String,
    pub(in crate::units) slug: String,
    pub(in crate::units) external_id: String,
    pub(in crate::units) installation: String,
}

impl Repository {
    pub(in crate::units) fn installation_id(&self) -> Option<u64> {
        self.installation.parse().ok().filter(|id| (1..=9_007_199_254_740_991).contains(id))
    }
}

pub(in crate::units) async fn repository(
    pool: &PgPool, caller: &IntakeCaller, source: &str,
) -> sqlx::Result<Option<Repository>> {
    let query = format!("SELECT r.id::text AS id, r.slug, r.external_id, i.external_id AS installation
        {REPOSITORIES} AND (r.id::text=$3 OR lower(r.slug)=lower($3))
        ORDER BY (r.id::text=$3) DESC, r.id LIMIT 2");
    let mut matched: Vec<Repository> = sqlx::query_as(&query)
        .bind(caller.org()).bind(caller.project()).bind(source).fetch_all(pool).await?;
    Ok(if matched.len() == 1 { matched.pop() } else { None })
}

pub(in crate::units) async fn may_select(pool: &PgPool, caller: &IntakeCaller, source: &str) -> Result<bool, String> {
    if caller.scope().is_none() {
        return Ok(true);
    }
    repository(pool, caller, source).await.map(|row| row.is_some()).map_err(|error| error.to_string())
}

pub(super) async fn list_items(
    storage: &ProjectReads, caller: &IntakeCaller, source_ids: &[Value], cursor: Option<&str>,
) -> Result<Page, String> {
    if source_ids.len() > MAX_SOURCES {
        return Err("GitHub source selection exceeds its limit".to_owned());
    }
    let page = requested_page(cursor);
    if page > MAX_PAGES {
        return Err("GitHub issue page exceeds its limit".to_owned());
    }
    let pages: Vec<_> = source_ids.iter().filter_map(Value::as_str)
        .map(|source| source_page(storage, caller, source, page)).collect();
    let mut reads = futures_util::stream::iter(pages).buffered(8);
    let mut items = Vec::new();
    let mut more = false;
    while let Some((next, mut listed)) = reads.try_next().await? {
        more |= next;
        items.append(&mut listed);
    }
    Ok(Page { items, next_cursor: (more && page < MAX_PAGES).then(|| (page + 1).to_string()) })
}

async fn source_page(
    storage: &ProjectReads, caller: &IntakeCaller, source: &str, page: i64,
) -> Result<(bool, Vec<Map<String, Value>>), String> {
    let Some(repo) = repository(&storage.pool, caller, source).await.map_err(|error| error.to_string())? else {
        return Ok((false, Vec::new()));
    };
    if let Some(project) = caller.project() {
        let selected = super::super::webhooks::github_issue_subscribed(
            &storage.pool, caller.org(), project, &repo.installation, &repo.external_id, &repo.slug,
        ).await.map_err(|error| error.to_string())?;
        if !selected {
            return Ok((false, Vec::new()));
        }
    }
    let installation = repo.installation_id().ok_or("Invalid GitHub installation")?;
    let parts = scarlett_runtime::github::rest::split_repo_full_name(&repo.slug)
        .ok_or("Invalid GitHub repository")?;
    use scarlett_runtime::github::rest::encode_path_segment;
    let base = format!("/repos/{}/{}", encode_path_segment(parts.owner), encode_path_segment(parts.repo));
    let issues = format!("{base}/issues?state=open&per_page={PAGE_SIZE}&page={page}");
    let pulls = format!("{base}/pulls?state=open&per_page={PAGE_SIZE}&page={page}");
    let ((more_issues, issues), (more_pulls, pulls)) = tokio::try_join!(
        fetch_page(storage, caller.org(), installation, &issues),
        fetch_page(storage, caller.org(), installation, &pulls),
    )?;
    let items = issues.iter().filter(|issue| !issue.get("pull_request").is_some_and(Value::is_object))
        .map(|issue| issue_item(&repo.id, &repo.external_id, &repo.slug, issue))
        .chain(pulls.iter().filter(|pull| pull.get("draft").and_then(Value::as_bool) != Some(true))
            .map(|pull| pull_item(&repo.id, &repo.external_id, &repo.slug, pull)))
        .collect();
    Ok((more_issues || more_pulls, items))
}

async fn fetch_page(storage: &ProjectReads, org: &str, installation: u64, path: &str) -> Result<(bool, Vec<Value>), String> {
    let response = storage.github_get(org, installation as f64, path).await
        .ok_or("GitHub credentials or response are unavailable")?;
    let response = response.error_for_status().map_err(|error| error.to_string())?;
    let more = has_next_page(&response);
    let rows: Vec<Value> = read_json(response).await.ok_or("Invalid GitHub response body")?;
    if rows.len() > PAGE_SIZE {
        return Err("GitHub returned too many items".to_owned());
    }
    Ok((more, rows))
}

pub(super) fn requested_page(cursor: Option<&str>) -> i64 {
    cursor
        .and_then(|cursor| js_parse_int(cursor).ok())
        .filter(|page| (1..=9_007_199_254_740_991).contains(page))
        .unwrap_or(1)
}

pub(super) fn js_parse_int(raw: &str) -> Result<i64, ()> {
    let text = js_trim(raw);
    let bytes = text.as_bytes();
    let mut index = 0;
    if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
        index += 1;
    }
    let start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if start == index {
        return Err(());
    }
    text[..index].parse().map_err(|_| ())
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(crate::units::factory_js_text::is_whitespace)
}

pub(super) fn issue_item(
    source_id: &str,
    external_id: &str,
    slug: &str,
    issue: &Value,
) -> Map<String, Value> {
    ordered(&[
        (
            "source",
            Value::Object(ordered(&[
                ("type", json!("issue")),
                (
                    "externalId",
                    Value::String(format!(
                        "{external_id}:{}",
                        number_text(issue.get("number"))
                    )),
                ),
                ("url", passthrough(issue.get("html_url"))),
            ])),
        ),
        ("sourceId", Value::String(source_id.to_owned())),
        ("title", passthrough(issue.get("title"))),
        ("status", json!("open")),
        ("labels", labels(issue.get("labels"))),
        ("createdAt", passthrough(issue.get("created_at"))),
        ("updatedAt", passthrough(issue.get("updated_at"))),
        (
            "metadata",
            Value::Object(ordered(&[
                ("repository", Value::String(slug.to_owned())),
                ("number", passthrough_number(issue.get("number"))),
                ("author", login_or_null(issue.get("user"))),
            ])),
        ),
    ])
}

pub(super) fn pull_item(
    source_id: &str,
    external_id: &str,
    slug: &str,
    pull: &Value,
) -> Map<String, Value> {
    ordered(&[
        (
            "source",
            Value::Object(ordered(&[
                ("type", json!("pull-request")),
                (
                    "externalId",
                    Value::String(format!("{external_id}:{}", number_text(pull.get("number")))),
                ),
                ("url", passthrough(pull.get("html_url"))),
            ])),
        ),
        ("sourceId", Value::String(source_id.to_owned())),
        ("title", passthrough(pull.get("title"))),
        ("status", json!("open")),
        ("createdAt", passthrough(pull.get("created_at"))),
        ("updatedAt", passthrough(pull.get("updated_at"))),
        (
            "metadata",
            Value::Object(ordered(&[
                ("repository", Value::String(slug.to_owned())),
                ("number", passthrough_number(pull.get("number"))),
                ("author", login_or_null(pull.get("user"))),
                ("baseBranch", ref_of(pull, "base")),
                ("headBranch", ref_of(pull, "head")),
            ])),
        ),
    ])
}

fn ref_of(pull: &Value, branch: &str) -> Value {
    pull.get(branch)
        .and_then(|branch| branch.get("ref"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn number_text(value: Option<&Value>) -> String {
    value.map_or("NaN".to_owned(), |value| match value {
        Value::Number(number) => js_number_string(number.as_f64().unwrap_or(f64::NAN)),
        _ => "NaN".to_owned(),
    })
}

fn passthrough(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}

fn passthrough_number(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Number(number)) => match number.as_f64() {
            Some(value) => json_number(value),
            _ => Value::Null,
        },
        _ => Value::Null,
    }
}

fn login_or_null(value: Option<&Value>) -> Value {
    value
        .and_then(|user| user.get("login"))
        .filter(|login| !login.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

fn labels(value: Option<&Value>) -> Value {
    let Some(Value::Array(labels)) = value else {
        return Value::Array(Vec::new());
    };
    Value::Array(
        labels
            .iter()
            .filter_map(|label| match label {
                Value::String(name) => Some(Value::String(name.clone())),
                other => other.get("name").filter(|name| name.is_string()).cloned(),
            })
            .filter(|name| name.as_str().is_some_and(|name| !name.is_empty()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_int_matches_js() {
        assert_eq!(js_parse_int("2"), Ok(2));
        assert_eq!(js_parse_int("0"), Ok(0));
        assert_eq!(js_parse_int("1.9"), Ok(1));
        assert_eq!(js_parse_int("1e3"), Ok(1));
        assert_eq!(js_parse_int("12abc"), Ok(12));
        assert_eq!(js_parse_int("9007199254740993"), Ok(9007199254740993));
    }
}
