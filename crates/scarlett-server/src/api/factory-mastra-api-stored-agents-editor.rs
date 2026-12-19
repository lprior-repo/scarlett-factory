use super::{build_export, native_json, response};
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

impl StoredAgentEditor {
    pub(super) fn from_environment() -> Option<Self> {
        use crate::launch_environment::var;
        if var("MASTRA_SOURCE_PROVIDER").as_deref() != Some("github") {
            return None;
        }
        let endpoint = var("MASTRA_SOURCE_PROVIDER_ENDPOINT")
            .or_else(|| var("MASTRA_SHARED_API_URL"))
            .or_else(|| var("MASTRA_CLOUD_API_ENDPOINT"))?;
        let token =
            var("MASTRA_PLATFORM_ACCESS_TOKEN").or_else(|| var("MASTRA_CLOUD_ACCESS_TOKEN"))?;
        let prefix = var("MASTRA_SOURCE_STORAGE_PATH_PREFIX");
        Self::from_source_control(
            &endpoint,
            &token,
            prefix.as_deref().unwrap_or("mastra/editor"),
        )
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
        id: &str,
        body: &Map<String, Value>,
        headers: &HeaderMap,
    ) -> Response {
        let title = format!("Update {id} agent override");
        let head = format!("mastra/{}", safe_ref(id));
        let mut payload = json!({"title":title,"headRef":head,"files":[]});
        if body.get("inspectOnly").and_then(Value::as_bool) != Some(true) {
            let export = match build_export(pool, id, body, headers).await {
                Ok(export) => export,
                Err(error) => return error,
            };
            let name = export.file_name;
            payload["body"] = json!(format!("Updates {name} from Mastra Studio."));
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
