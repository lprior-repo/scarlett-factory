use super::{export::build_export, native_json, response};
use crate::units::contract::agent_api::stored_scope::StoredScope;
use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use rig_reqwest::reqwest::{self, Url};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::units) struct StoredAgentEditor(Arc<SourceProvider>);
struct SourceProvider {
    endpoint: Url,
    token: String,
    prefix: String,
}

// Native operator settings. The service URL and its dedicated token must both be
// set; no default endpoint exists and no other setting supplies either value.
const URL_SETTING: &str = "SCARLETT_STORED_AGENT_CHANGE_REQUEST_URL";
const TOKEN_SETTING: &str = "SCARLETT_STORED_AGENT_CHANGE_REQUEST_TOKEN";
const PATH_PREFIX_SETTING: &str = "SCARLETT_STORED_AGENT_CHANGE_REQUEST_PATH_PREFIX";

impl StoredAgentEditor {
    pub(super) fn from_process_env() -> Option<Self> {
        Self::from_launch(crate::launch_environment::var)
    }

    fn from_launch(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let setting = |name: &str| {
            get(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let (url, token) = (setting(URL_SETTING), setting(TOKEN_SETTING));
        if url.is_none() && token.is_none() {
            return None;
        }
        match Self::from_settings(url, token, setting(PATH_PREFIX_SETTING)) {
            Ok(editor) => Some(editor),
            Err(reason) => {
                tracing::warn!(
                    url_setting = URL_SETTING,
                    token_setting = TOKEN_SETTING,
                    reason,
                    "stored agent change requests disabled"
                );
                None
            }
        }
    }

    fn from_settings(
        url: Option<String>,
        token: Option<String>,
        prefix: Option<String>,
    ) -> Result<Self, &'static str> {
        let url = url.ok_or("the URL setting is missing")?;
        let token = token.ok_or("the token setting is missing")?;
        if !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("the token must be visible ASCII without spaces");
        }
        Self::from_source_control(&url, &token, prefix.as_deref().unwrap_or_default())
            .ok_or("the URL or path prefix is not accepted")
    }

    pub(in crate::units) fn from_source_control(
        endpoint: &str,
        token: &str,
        prefix: &str,
    ) -> Option<Self> {
        let base = endpoint.trim_end_matches('/');
        let base = base.strip_suffix("/v1").unwrap_or(base);
        let url = Url::parse(&format!(
            "{base}/v1/server/source-storage/github/change-requests"
        ))
        .ok()?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if token.trim().is_empty()
            || (url.scheme() != "https" && !(local && url.scheme() == "http"))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let prefix = prefix.trim_matches('/').trim_start_matches("./");
        if prefix.contains('\\')
            || prefix
                .split('/')
                .any(|segment| matches!(segment, "." | ".."))
        {
            return None;
        }
        Some(Self(Arc::new(SourceProvider {
            endpoint: url,
            token: token.to_owned(),
            prefix: prefix.to_owned(),
        })))
    }

    pub(super) async fn change_request(
        &self,
        pool: &PgPool,
        scope: &StoredScope,
        id: &str,
        body: &Map<String, Value>,
        headers: &HeaderMap,
    ) -> Response {
        let title = format!("Update {id} agent override");
        let head = format!("scarlett/{}", safe_ref(id));
        let mut payload = json!({"title":title,"headRef":head,"files":[]});
        if body.get("inspectOnly").and_then(Value::as_bool) != Some(true) {
            let export = match build_export(pool, scope, id, body, headers).await {
                Ok(export) => export,
                Err(error) => return error,
            };
            let name = export.file_name;
            payload["body"] = json!(format!("Updates {name} from Scarlett Studio."));
            let path = if self.0.prefix.is_empty() {
                name
            } else {
                format!("{}/{name}", self.0.prefix)
            };
            let message = change_message(
                id,
                body.get("userName").and_then(Value::as_str),
                body.get("changeMessage").and_then(Value::as_str),
            );
            payload["files"] = json!([{"path":path,"content":export.content,"message":message}]);
        }
        match self.submit(payload).await {
            Some(result) => native_json(StatusCode::OK, result, headers),
            None => response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error opening stored agent change request",
                headers,
            ),
        }
    }

    async fn submit(&self, payload: Value) -> Option<Value> {
        let bytes = serde_json::to_vec(&payload).ok()?;
        if bytes.len() > 1_048_576 {
            return None;
        }
        let mut response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .ok()?
            .post(self.0.endpoint.clone())
            .bearer_auth(&self.0.token)
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .body(bytes)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut result = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > 65_536usize.saturating_sub(result.len()) {
                return None;
            }
            result.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice::<Value>(&result).ok()?;
        value.as_object()?;
        Some(value)
    }
}

fn safe_ref(id: &str) -> String {
    let mut value = String::with_capacity(id.len());
    let mut replacing = false;
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            value.push(ch);
            replacing = false;
        } else if !replacing {
            value.push('-');
            replacing = true;
        }
    }
    let value = value.trim_matches('-');
    if value.is_empty() {
        "agent".to_owned()
    } else {
        value.to_owned()
    }
}

fn change_message(id: &str, user_name: Option<&str>, message: Option<&str>) -> String {
    let normalize = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let message = message
        .map(normalize)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| format!("Update {id} agent override"));
    user_name
        .map(normalize)
        .filter(|text| !text.is_empty())
        .map(|name| format!("{message} by {name}"))
        .unwrap_or(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "SCARLETT_STORED_AGENT_CHANGE_REQUEST_URL";
    const TOKEN: &str = "SCARLETT_STORED_AGENT_CHANGE_REQUEST_TOKEN";
    const PREFIX: &str = "SCARLETT_STORED_AGENT_CHANGE_REQUEST_PATH_PREFIX";
    const SERVICE: &str = "https://changes.example";
    const CREDENTIAL: &str = "scoped-token";

    fn editor_from(pairs: &[(&str, &str)]) -> Option<StoredAgentEditor> {
        StoredAgentEditor::from_launch(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn change_requests_need_the_explicit_native_url_and_token() {
        assert!(editor_from(&[]).is_none());
        let hosted = editor_from(&[
            ("SCARLETT_SOURCE_PROVIDER", "github"),
            ("SCARLETT_SOURCE_PROVIDER_ENDPOINT", SERVICE),
            ("SCARLETT_SHARED_API_URL", SERVICE),
            ("SCARLETT_CLOUD_API_ENDPOINT", SERVICE),
            ("SCARLETT_PLATFORM_ACCESS_TOKEN", CREDENTIAL),
            ("SCARLETT_CLOUD_ACCESS_TOKEN", CREDENTIAL),
        ]);
        assert!(hosted.is_none(), "hosted settings are inert");
        let without_token = editor_from(&[(URL, SERVICE)]);
        let without_url = editor_from(&[(TOKEN, CREDENTIAL)]);
        assert!(without_token.is_none() && without_url.is_none());
        let blank_url = editor_from(&[(URL, "  "), (TOKEN, CREDENTIAL)]);
        assert!(blank_url.is_none(), "blank values count as unset");
        let configured = editor_from(&[
            (URL, " https://changes.example/v1/ "),
            (TOKEN, CREDENTIAL),
            (PREFIX, " ./ops/agents/ "),
        ]);
        let configured = configured.expect("explicit settings configure the service");
        assert_eq!(
            configured.0.endpoint.as_str(),
            "https://changes.example/v1/server/source-storage/github/change-requests"
        );
        assert_eq!(configured.0.prefix, "ops/agents");
    }

    #[test]
    fn settings_cannot_bypass_service_token_or_prefix_validation() {
        let loopback = editor_from(&[(URL, "http://127.0.0.1:9"), (TOKEN, CREDENTIAL)]);
        assert!(loopback.is_some(), "loopback may use plain HTTP");
        for (service, credential, path) in [
            ("http://changes.example", CREDENTIAL, ""),
            ("https://user:pw@changes.example", CREDENTIAL, ""),
            ("https://changes.example/?query=1", CREDENTIAL, ""),
            ("https://changes.example/#fragment", CREDENTIAL, ""),
            (SERVICE, "scoped token", ""),
            (SERVICE, "scoped\ntoken", ""),
            (SERVICE, CREDENTIAL, "../escape"),
            (SERVICE, CREDENTIAL, "ops\\agents"),
        ] {
            let editor = editor_from(&[(URL, service), (TOKEN, credential), (PREFIX, path)]);
            assert!(editor.is_none(), "{service} {path}");
        }
    }
}
