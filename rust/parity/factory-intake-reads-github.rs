use rig_reqwest::reqwest;
use std::sync::Arc;
use std::time::Duration;

use factory_github::js::{js_number_string, json_number};
use mastra_contracts::js_json::write_js_value;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{Page, ordered};
use crate::units::github_collaborator::GithubAppAuth;

const API_BASE: &str = "https://api.github.com";
const PAGE_SIZE: usize = 30;
const READ_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) async fn list_sources(pool: &PgPool) -> Result<Vec<Map<String, Value>>, String> {
    let installations: Vec<(String,)> = sqlx::query_as(
        "SELECT id::text FROM source_control_installations WHERE integration_id = 'github' AND org_id = 'local' ORDER BY ctid",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut sources = Vec::new();
    for (installation_id,) in installations {
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT id::text, slug, default_branch FROM source_control_repositories WHERE installation_id = $1 ORDER BY ctid",
        )
        .bind(&installation_id)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;
        sources.extend(rows.into_iter().map(|(id, slug, default_branch)| {
            ordered(&[
                ("id", Value::String(id)),
                ("name", Value::String(slug)),
                ("type", json!("repository")),
                (
                    "metadata",
                    Value::Object(ordered(&[(
                        "defaultBranch",
                        default_branch.map_or(Value::Null, Value::String),
                    )])),
                ),
            ])
        }));
    }
    Ok(sources)
}

#[derive(Clone)]
enum Auth {
    Token(String),
    App(Arc<GithubAppAuth>),
}

pub(super) async fn list_items(
    pool: &PgPool,
    app: Option<&Arc<GithubAppAuth>>,
    source_ids: &[Value],
    cursor: Option<&str>,
) -> Result<Page, String> {
    let auth = match token_from_env() {
        Some(token) => Auth::Token(token),
        None => Auth::App(app.ok_or("GitHub integration is not configured")?.clone()),
    };
    let page = requested_page(cursor);
    let client = reqwest_client()?;
    let reads = source_ids
        .iter()
        .filter_map(|source_id| source_id.as_str())
        .map(|source_id| {
            let client = client.clone();
            let auth = auth.clone();
            async move {
                let (external_id, slug, installation_row) =
                    match repository(pool, source_id).await? {
                        Some(row) => row,
                        None => return Ok(SourcePage::default()),
                    };
                let Ok(installation_id) = js_parse_int(&installation_row) else {
                    return Ok(SourcePage::default());
                };
                let token = match &auth {
                    Auth::Token(token) => token.clone(),
                    Auth::App(app) => app
                        .installation_access_token(installation_id as f64)
                        .await
                        .ok_or("GitHub installation token is unavailable")?,
                };
                let Some(parts) = factory_github::rest::split_repo_full_name(&slug) else {
                    return Ok(SourcePage::default());
                };
                let issues_url = format!(
                    "{API_BASE}/repos/{}/{}/issues?state=open&per_page={PAGE_SIZE}&page={page}",
                    parts.owner, parts.repo
                );
                let pulls_url = format!(
                    "{API_BASE}/repos/{}/{}/pulls?state=open&per_page={PAGE_SIZE}&page={page}",
                    parts.owner, parts.repo
                );
                let (issues, pulls) = tokio::join!(
                    fetch(&client, &token, &issues_url),
                    fetch(&client, &token, &pulls_url)
                );
                let issues = issues?;
                let pulls = pulls?;
                let mut items: Vec<Map<String, Value>> = Vec::new();
                if let Value::Array(issues) = &issues {
                    items.extend(
                        issues
                            .iter()
                            .filter(|issue| !js_truthy(issue.get("pull_request")))
                            .map(|issue| issue_item(source_id, external_id.clone(), &slug, issue)),
                    );
                }
                if let Value::Array(pulls) = &pulls {
                    items.extend(
                        pulls
                            .iter()
                            .filter(|pull| !js_truthy(pull.get("draft")))
                            .map(|pull| pull_item(source_id, external_id.clone(), &slug, pull)),
                    );
                }
                Ok(SourcePage {
                    items,
                    has_next: raw_len(&issues) == PAGE_SIZE || raw_len(&pulls) == PAGE_SIZE,
                })
            }
        });
    let pages: Vec<Result<SourcePage, String>> = futures_util::future::join_all(reads).await;
    let mut items = Vec::new();
    let mut has_next = false;
    for page in pages {
        let page = page?;
        has_next |= page.has_next;
        items.extend(page.items);
    }
    Ok(Page {
        items,
        next_cursor: has_next.then(|| js_number_string(page as f64 + 1.0)),
    })
}

#[derive(Default)]
struct SourcePage {
    items: Vec<Map<String, Value>>,
    has_next: bool,
}

fn token_from_env() -> Option<String> {
    std::env::var("GITHUB_ACCESS_TOKEN")
        .ok()
        .filter(|token| !token.trim().is_empty())
}

pub(super) fn requested_page(cursor: Option<&str>) -> i64 {
    cursor
        .and_then(|cursor| js_parse_int(cursor).ok())
        .filter(|page| js_is_safe_integer(*page) && *page > 0)
        .unwrap_or(1)
}

fn js_is_safe_integer(value: i64) -> bool {
    value.abs() <= 9_007_199_254_740_991
}

pub(super) fn js_parse_int(raw: &str) -> Result<i64, ()> {
    let text = js_trim(raw);
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut sign = 1i64;
    if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
        sign = if bytes[index] == b'-' { -1 } else { 1 };
        index += 1;
    }
    let start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if start == index {
        return Err(());
    }
    let digits = &text[start..index];
    let value = digits.parse::<i128>().map_err(|_| ())?;
    Ok((sign as i128 * value) as i64)
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(crate::units::factory_js_text::is_whitespace)
}

async fn repository(
    pool: &PgPool,
    source_id: &str,
) -> Result<Option<(String, String, String)>, String> {
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT r.external_id, r.slug, i.external_id FROM source_control_repositories r JOIN source_control_installations i ON i.id::text = r.installation_id WHERE r.id::text = $1::text AND i.integration_id = 'github' AND i.org_id = 'local'",
    )
    .bind(source_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(row)
}

fn reqwest_client() -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().timeout(READ_TIMEOUT);
    if let Ok(path) = std::env::var("SCARLETT_PARITY_GITHUB_CA_FILE") {
        let pem = std::fs::read(&path).map_err(|error| error.to_string())?;
        let root = reqwest::Certificate::from_pem(&pem).map_err(|error| error.to_string())?;
        builder = builder.add_root_certificate(root);
    }
    builder.build().map_err(|error| error.to_string())
}

async fn fetch(client: &reqwest::Client, token: &str, url: &str) -> Result<Value, String> {
    let response = client
        .get(url)
        .header("authorization", format!("token {token}"))
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "octokit-rest.js/22.0.0")
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    let body = response.bytes().await.map_err(|error| error.to_string())?;
    if !status.is_success() {
        return Err(octokit_error_message(status.as_u16(), &body));
    }
    serde_json::from_slice::<Value>(&body).map_err(|error| error.to_string())
}

pub(super) fn octokit_error_message(status: u16, body: &[u8]) -> String {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let suffix = |fields: &Map<String, Value>| {
        fields
            .get("documentation_url")
            .map(|url| format!(" - {}", js_to_string(url)))
            .unwrap_or_default()
    };
    match parsed {
        Some(Value::Object(ref fields)) if fields.contains_key("message") => {
            match fields.get("errors") {
                Some(Value::Array(errors)) => format!(
                    "{}: {}{}",
                    js_to_string(fields.get("message").unwrap_or(&Value::Null)),
                    errors
                        .iter()
                        .map(js_to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                    suffix(fields)
                ),
                _ => format!(
                    "{}{}",
                    js_to_string(fields.get("message").unwrap_or(&Value::Null)),
                    suffix(fields)
                ),
            }
        }
        Some(Value::String(text)) => text,
        _ => format!("HTTP {status}"),
    }
}

fn js_to_string(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::String(text) => out.push_str(text),
        Value::Null => out.push_str("null"),
        Value::Array(_) | Value::Object(_) => write_js_value(value, &mut out),
        other => write_js_value(other, &mut out),
    }
    out
}

fn raw_len(value: &Value) -> usize {
    value.as_array().map(Vec::len).unwrap_or(0)
}

pub(super) fn issue_item(
    source_id: &str,
    external_id: String,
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
    external_id: String,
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

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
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
