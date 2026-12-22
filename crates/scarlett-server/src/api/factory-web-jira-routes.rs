#![forbid(unsafe_code)]

use std::time::Duration;

use axum::Extension;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Router, routing::any};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rig_reqwest::reqwest::{self, header};
use serde_json::{Value, json};
use url::Url;

use super::*;

const LOCAL_ORG: &str = "local";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: usize = 1_048_576;
const MAX_PROJECT_PAGES: usize = 50;

#[derive(Clone)]
struct JiraConfig {
    base: Url,
    site: String,
    host: String,
    authorization: String,
}

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/web/jira/status", any(status))
        .route("/web/jira/projects", any(projects))
        .route("/web/jira/issues/{identifier}", any(issue))
}

fn configured() -> Option<JiraConfig> {
    let base = crate::launch_environment::var("JIRA_BASE_URL")?;
    let email = crate::launch_environment::var("JIRA_EMAIL")?;
    let token = crate::launch_environment::var("JIRA_API_TOKEN")?;
    jira_config(&base, &email, &token)
}

fn jira_config(base: &str, email: &str, token: &str) -> Option<JiraConfig> {
    if email.is_empty() || token.is_empty() {
        return None;
    }
    let mut base = Url::parse(base).ok()?;
    if base.scheme() != "https"
        || base.host_str().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return None;
    }
    let host = match base.port() {
        Some(port) => format!("{}:{port}", base.host_str()?),
        None => base.host_str()?.to_owned(),
    };
    let site = base.as_str().trim_end_matches('/').to_owned();
    base.set_path(&format!("{}/", base.path().trim_end_matches('/')));
    let authorization = format!("Basic {}", STANDARD.encode(format!("{email}:{token}")));
    Some(JiraConfig {
        base,
        site,
        host,
        authorization,
    })
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Jira HTTP client unavailable".to_owned())
}

async fn jira_get(
    config: &JiraConfig,
    path: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    let mut url = config
        .base
        .join(path)
        .map_err(|_| "Jira URL is invalid".to_owned())?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let response = client()?
        .get(url)
        .header(header::AUTHORIZATION, &config.authorization)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| "Jira did not answer the request".to_owned())?;
    let status = response.status();
    if !status.is_success() {
        return Err(
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                "Jira rejected the configured credentials".to_owned()
            } else {
                format!("Jira API request failed ({})", status.as_u16())
            },
        );
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Jira response could not be read".to_owned())?;
        if body
            .len()
            .checked_add(chunk.len())
            .is_none_or(|len| len > MAX_RESPONSE_BYTES)
        {
            return Err("Jira response exceeded the 1 MiB limit".to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "Jira returned invalid JSON".to_owned())
}

async fn status(Extension(_storage): Extension<ProjectReads>, request: Request) -> Response {
    if request.method() != axum::http::Method::GET {
        return factory_request_gate::not_found(&request);
    }
    let Some(config) = configured() else {
        return native_json(
            StatusCode::OK,
            json!({
                "enabled":false,"configured":false,"mode":"direct","site":null,"reason":"missing_config",
                "diagnostics":{"jiraConfigured":false,"factoryAuthEnabled":true,"appDbConfigured":true}
            }),
            request.headers(),
        );
    };
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","reason":"auth_required"}),
            request.headers(),
        );
    }
    match jira_get(&config, "rest/api/3/serverInfo", &[]).await {
        Ok(_) => native_json(
            StatusCode::OK,
            json!({
                "enabled":true,"configured":true,"mode":"direct","site":config.host,"reason":"ready",
                "diagnostics":{"jiraConfigured":true,"factoryAuthEnabled":true,"appDbConfigured":true}
            }),
            request.headers(),
        ),
        Err(message) => {
            eprintln!("Native Jira status read failed: {message}");
            native_json(
                StatusCode::BAD_GATEWAY,
                json!({
                    "error":"jira_unavailable","message":message,"enabled":true,"configured":true,
                    "mode":"direct","site":config.host,"reason":"unavailable",
                    "diagnostics":{"jiraConfigured":true,"factoryAuthEnabled":true,"appDbConfigured":true}
                }),
                request.headers(),
            )
        }
    }
}

async fn projects(Extension(_storage): Extension<ProjectReads>, request: Request) -> Response {
    if request.method() != axum::http::Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","reason":"auth_required"}),
            request.headers(),
        );
    }
    let Some(config) = configured() else {
        return native_json(StatusCode::OK, json!({"projects":[]}), request.headers());
    };
    let mut projects = Vec::new();
    let mut start_at = 0usize;
    for _ in 0..MAX_PROJECT_PAGES {
        let page = match jira_get(
            &config,
            "rest/api/3/project/search",
            &[
                ("startAt", start_at.to_string()),
                ("maxResults", "50".to_owned()),
            ],
        )
        .await
        {
            Ok(page) => page,
            Err(message) => {
                return native_json(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":"jira_unavailable","message":message}),
                    request.headers(),
                );
            }
        };
        let Some(values) = page.get("values").and_then(Value::as_array) else {
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"jira_unavailable","message":"Jira project response omitted values"}),
                request.headers(),
            );
        };
        projects.extend(values.iter().map(|project| {
            json!({
                "id":project.get("id").cloned().unwrap_or(Value::Null),
                "name":project.get("name").cloned().unwrap_or(Value::Null),
                "key":project.get("key").cloned().unwrap_or(Value::Null),
                "site":config.host,
            })
        }));
        if page.get("isLast").and_then(Value::as_bool) == Some(true) || values.is_empty() {
            return native_json(
                StatusCode::OK,
                json!({"projects":projects}),
                request.headers(),
            );
        }
        let Some(next) = start_at.checked_add(values.len()) else {
            break;
        };
        start_at = next;
    }
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({"error":"jira_unavailable","message":"Jira project pagination exceeded its limit"}),
        request.headers(),
    )
}

async fn issue(Extension(storage): Extension<ProjectReads>, request: Request) -> Response {
    if request.method() != axum::http::Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","reason":"auth_required"}),
            request.headers(),
        );
    }
    let Some(config) = configured() else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"issue_not_found"}),
            request.headers(),
        );
    };
    let identifier = request.uri().path().rsplit('/').next().unwrap_or_default();
    if !is_issue_key(identifier) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_issue_identifier"}),
            request.headers(),
        );
    }
    let mut factory_project_id = None;
    let mut issue_ref = None;
    for (key, value) in form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
    {
        match key.as_ref() {
            "factoryProjectId" => factory_project_id = Some(value.into_owned()),
            "issueRef" => issue_ref = Some(value.into_owned()),
            _ => {}
        }
    }
    let Some(factory_project_id) =
        factory_project_id.filter(|id| super::factory_projects::is_uuid(id))
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_factory_project_id"}),
            request.headers(),
        );
    };
    let Some(issue_ref) =
        issue_ref.filter(|value| !value.is_empty() && value.encode_utf16().count() <= 2048)
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_issue_ref"}),
            request.headers(),
        );
    };
    let configured =
        match super::factory_intake_config::get_config(&storage.pool, LOCAL_ORG, &["jira"], true)
            .await
        {
            Ok(Some(config)) => config,
            _ => return super::factory_intake_catalog::unavailable(request.headers()),
        };
    let Some(selection) = configured.get("jira") else {
        return super::factory_intake_catalog::unavailable(request.headers());
    };
    if selection.get("enabled").and_then(Value::as_bool) != Some(true) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"jira_intake_disabled","message":"Jira intake is turned off in Settings."}),
            request.headers(),
        );
    }
    let selected: Vec<&str> = selection
        .get("sourceIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if selected.is_empty() {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"issue_not_found"}),
            request.headers(),
        );
    }
    let binding_json = match scarlett_runtime::adapters::intake_bindings::get_initialized(
        &storage.pool,
        LOCAL_ORG,
    )
    .await
    {
        Ok(Some(text)) => serde_json::from_str::<Value>(&text).ok(),
        Ok(None) => None,
        Err(_) => return super::factory_intake_catalog::unavailable(request.headers()),
    };
    let Some(bindings) = binding_json
        .as_ref()
        .and_then(|value| value.get("bindings"))
        .and_then(Value::as_array)
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"issue_not_found"}),
            request.headers(),
        );
    };
    let path = format!(
        "rest/api/3/issue/{}",
        url::form_urlencoded::byte_serialize(issue_ref.as_bytes()).collect::<String>()
    );
    match jira_get(
        &config,
        &path,
        &[("fields", "summary,description,project".to_owned())],
    )
    .await
    {
        Ok(issue)
            if issue
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| key.eq_ignore_ascii_case(identifier)) =>
        {
            let source = issue
                .pointer("/fields/project/id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let permitted = bindings.iter().any(|binding| {
                binding.get("integrationId").and_then(Value::as_str) == Some("jira")
                    && binding.get("factoryProjectId").and_then(Value::as_str)
                        == Some(factory_project_id.as_str())
                    && binding.get("sourceId").and_then(Value::as_str) == Some(source)
                    && selected.contains(&source)
            });
            if !permitted {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"issue_not_found"}),
                    request.headers(),
                );
            }
            let description = description_text(issue.pointer("/fields/description"));
            native_json(
                StatusCode::OK,
                json!({
                    "identifier":issue["key"], "title":issue.pointer("/fields/summary").cloned().unwrap_or(Value::Null),
                    "url":format!("{}/browse/{}",config.site,issue["key"].as_str().unwrap_or_default()), "description":description
                }),
                request.headers(),
            )
        }
        Ok(_) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"issue_not_found"}),
            request.headers(),
        ),
        Err(message) => native_json(
            StatusCode::BAD_GATEWAY,
            json!({"error":"jira_unavailable","message":message}),
            request.headers(),
        ),
    }
}

fn is_issue_key(value: &str) -> bool {
    let Some((project, number)) = value.split_once('-') else {
        return false;
    };
    !project.is_empty()
        && project.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn description_text(value: Option<&Value>) -> String {
    fn visit(value: &Value, output: &mut String) {
        match value {
            Value::Object(object) => {
                if object.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(text) = object.get("text").and_then(Value::as_str) {
                        output.push_str(text);
                    }
                }
                for (key, child) in object {
                    if key != "text" {
                        visit(child, output);
                    }
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        output.push('\n');
                    }
                    visit(item, output);
                }
            }
            _ => {}
        }
    }
    let mut output = String::new();
    if let Some(value) = value {
        visit(value, &mut output);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_accepts_only_https_without_credentials_or_query_components() {
        assert!(jira_config("https://example.atlassian.net", "a@example.net", "token").is_some());
        for base in [
            "http://example.atlassian.net",
            "https://user@example.atlassian.net",
            "https://example.atlassian.net?next=x",
            "https://example.atlassian.net/#fragment",
        ] {
            assert!(jira_config(base, "a@example.net", "token").is_none());
        }
        assert!(jira_config("https://example.atlassian.net", "", "token").is_none());
    }

    #[tokio::test]
    async fn request_uses_basic_auth_and_parses_only_the_loopback_response() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let mut read = 0;
            while read < request.len() && !request[..read].ends_with(b"\r\n\r\n") {
                let count = stream.read(&mut request[read..]).unwrap();
                assert_ne!(count, 0, "client closed before finishing headers");
                read += count;
            }
            let request = String::from_utf8_lossy(&request[..read]);
            assert!(request.starts_with("GET /rest/api/3/serverInfo HTTP/1.1"));
            let expected = format!(
                "authorization: basic {}",
                STANDARD.encode("a@example.net:token")
            );
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains(&expected.to_ascii_lowercase())
            );
            let body = r#"{"serverTitle":"local"}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let base = Url::parse(&format!("http://{address}/")).unwrap();
        let config = JiraConfig {
            host: address.to_string(),
            site: format!("http://{address}"),
            authorization: format!("Basic {}", STANDARD.encode("a@example.net:token")),
            base,
        };
        let response = jira_get(&config, "rest/api/3/serverInfo", &[])
            .await
            .unwrap();
        assert_eq!(response["serverTitle"], "local");
        server.join().unwrap();
    }
}
