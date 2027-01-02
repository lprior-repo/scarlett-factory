use super::{
    HeaderMap, PgPool, Request, RequestAuth, Response, StatusCode, Value, authorize, error, json,
    native_json, query_number_value, query_value,
};
use rig_reqwest::reqwest::{
    self,
    header::{HeaderMap as OutgoingHeaders, HeaderValue},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Map;
use std::time::Duration;
use url::Url;

#[path = "providers-composio-accounts.rs"]
mod accounts;

const API: &str = "https://backend.composio.dev/api/v3.1";
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Client {
    http: reqwest::Client,
    #[cfg(test)]
    endpoint: Option<String>,
}

pub(super) enum Failure {
    Upstream,
    Storage,
    Missing,
    Invalid(&'static str),
}

impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

type Result<T> = std::result::Result<T, Failure>;

pub(super) fn unconfigured(headers: &HeaderMap) -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Composio is not configured",
        headers,
    )
}

pub(super) fn respond(result: Result<Value>, headers: &HeaderMap) -> Response {
    let (status, message) = match result {
        Ok(value) => return native_json(StatusCode::OK, value, headers),
        Err(Failure::Invalid(reason)) => (StatusCode::BAD_REQUEST, reason),
        Err(Failure::Missing) => (StatusCode::NOT_FOUND, "Connection not found"),
        Err(Failure::Storage) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error accessing tool provider connections",
        ),
        Err(Failure::Upstream) => (
            StatusCode::BAD_GATEWAY,
            "Invalid or unavailable Composio response",
        ),
    };
    error(status, message, headers)
}

pub(super) struct Authorization<'a> {
    pub org: &'a str,
    pub project: uuid::Uuid,
    pub owner: &'a str,
    pub scope: &'a str,
    pub toolkit: &'a str,
    pub existing: Option<&'a str>,
    pub label: Option<&'a str>,
    pub fields: Option<&'a Map<String, Value>>,
    pub shared: Option<&'a Value>,
}

#[derive(Deserialize)]
struct Page<T> {
    items: Vec<T>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Toolkit {
    slug: String,
}

#[derive(Deserialize)]
struct Config {
    id: String,
    status: String,
    toolkit: Toolkit,
    #[serde(default)]
    expected_input_fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    name: String,
    #[serde(rename = "displayName")]
    display_name: String,
    description: String,
    #[serde(rename = "type")]
    kind: String,
    required: bool,
    user_visible: bool,
}

#[derive(Deserialize)]
struct Link {
    connected_account_id: String,
    redirect_url: String,
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

impl Client {
    pub(super) fn from_environment() -> Option<Self> {
        Self::new(crate::launch_environment::var("COMPOSIO_API_KEY")?.trim())
    }

    fn new(key: &str) -> Option<Self> {
        if key.is_empty() {
            return None;
        }
        let mut value = HeaderValue::from_str(key).ok()?;
        value.set_sensitive(true);
        let mut headers = OutgoingHeaders::new();
        headers.insert("x-api-key", value);
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15))
            .build()
            .ok()?;
        Some(Self {
            http,
            #[cfg(test)]
            endpoint: None,
        })
    }

    fn url(&self, path: &str) -> Result<Url> {
        let base = API;
        #[cfg(test)]
        let base = self.endpoint.as_deref().unwrap_or(base);
        Url::parse(&format!("{base}/{path}")).map_err(|_| Failure::Upstream)
    }

    async fn send<T: DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T> {
        let mut response = request.send().await.map_err(|_| Failure::Upstream)?;
        if !response.status().is_success() {
            return Err(Failure::Upstream);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Upstream)? {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(Failure::Upstream);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failure::Upstream)
    }

    async fn config(&self, toolkit: &str) -> Result<Config> {
        let mut url = self.url("auth_configs")?;
        url.query_pairs_mut()
            .append_pair("toolkit_slug", toolkit)
            .append_pair("show_disabled", "false")
            .append_pair("limit", "200");
        let page: Page<Config> = self.send(self.http.get(url)).await?;
        let mut enabled = page
            .items
            .into_iter()
            .filter(|item| item.status == "ENABLED" && item.toolkit.slug == toolkit);
        let config = enabled.next().ok_or(Failure::Invalid(
            "No enabled Composio auth config for this toolkit",
        ))?;
        if enabled.next().is_some() || page.next_cursor.is_some_and(|s| !s.is_empty()) {
            return Err(Failure::Invalid(
                "Enable exactly one Composio auth config for this toolkit",
            ));
        }
        if config.id.is_empty() {
            return Err(Failure::Upstream);
        }
        Ok(config)
    }

    async fn link(&self, auth: &Authorization<'_>) -> Result<Link> {
        if auth.shared.is_some() && auth.fields.is_some() {
            return Err(Failure::Invalid(
                "Shared Composio accounts cannot use custom connection fields",
            ));
        }
        let config = self.config(auth.toolkit).await?;
        #[derive(serde::Serialize)]
        struct Payload<'a> {
            auth_config_id: &'a str,
            user_id: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            connection_data: Option<&'a Map<String, Value>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            experimental: Option<Value>,
        }
        if let Some(fields) = auth.fields
            && fields.keys().any(|name| {
                !config
                    .expected_input_fields
                    .iter()
                    .any(|f| f.user_visible && &f.name == name)
            })
        {
            return Err(Failure::Invalid("Unknown Composio connection field"));
        }
        let body = Payload {
            auth_config_id: &config.id,
            user_id: auth.existing.unwrap_or(auth.owner),
            connection_data: auth.fields,
            experimental: auth.shared.map(shared_account),
        };
        let request = self
            .http
            .post(self.url("connected_accounts/link")?)
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&body).map_err(|_| Failure::Upstream)?);
        let link: Link = self.send(request).await?;
        let url = Url::parse(&link.redirect_url).map_err(|_| Failure::Upstream)?;
        if !valid_id(&link.connected_account_id)
            || url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Failure::Upstream);
        }
        Ok(link)
    }

    pub(super) async fn authorize(&self, pool: &PgPool, auth: Authorization<'_>) -> Result<Value> {
        if let Some(existing) = auth.existing {
            auth.check_owner(pool, existing).await?;
        }
        let link = self.link(&auth).await?;
        auth.save(pool, &link.connected_account_id).await?;
        Ok(json!({"authId":link.connected_account_id,"url":link.redirect_url}))
    }

    pub(super) async fn read(
        &self,
        pool: &PgPool,
        auth: &RequestAuth,
        provider: &Value,
        route: &str,
        query: Query,
    ) -> Result<Value> {
        if let Some(id) = route.strip_prefix("auth-status/") {
            return self
                .poll(pool, auth, &crate::units::hono_decode_component(id))
                .await;
        }
        if !authorize::registered(provider, &query.toolkit) {
            return Err(Failure::Invalid("Unsupported Composio toolkit"));
        }
        if route == "connections" {
            return self.list(pool, auth, query).await;
        }
        let fields = self.config(&query.toolkit).await?.expected_input_fields.into_iter()
            .filter(|field| field.required && field.user_visible).map(|field| {
                let kind = match field.kind.to_ascii_lowercase().as_str() {
                    "integer" | "int" | "float" | "number" => "number",
                    "bool" | "boolean" => "boolean",
                    _ => "string",
                };
                json!({"name":field.name,"displayName":field.display_name,"description":field.description,"type":kind,"required":true})
            }).collect::<Vec<_>>();
        Ok(json!({"fields":fields}))
    }
}

fn shared_account(shared: &Value) -> Value {
    let mut settings = json!({"account_type":"SHARED"});
    for (name, key) in [
        ("allowAllUsers", "allow_all_users"),
        ("allowedUserIds", "allowed_user_ids"),
        ("notAllowedUserIds", "not_allowed_user_ids"),
    ] {
        if let Some(value) = shared["acl"].get(name) {
            settings["acl_config_for_shared"][key] = value.clone();
        }
    }
    settings
}

pub(super) fn handles(route: &str) -> bool {
    matches!(route, "connection-fields" | "connections") || route.starts_with("auth-status/")
}

pub(super) struct Query {
    toolkit: String,
    scope: Option<String>,
    page: i64,
    per_page: i64,
}

impl Query {
    pub(super) fn parse(request: &Request) -> Self {
        let number = |name, default| {
            query_value(request, name)
                .and_then(|raw| query_number_value(&raw))
                .map_or(default, |v| v as i64)
        };
        Self {
            toolkit: query_value(request, "toolkit").unwrap_or_default(),
            scope: query_value(request, "scope"),
            page: number("page", 1),
            per_page: number("perPage", 50),
        }
    }
}

#[cfg(test)]
impl super::ProviderRegistryConfig {
    pub(super) fn with_composio(mut self, address: std::net::SocketAddr) -> Self {
        assert!(address.ip().is_loopback());
        let mut client = Client::new("test-project").expect("test client");
        client.endpoint = Some(format!("http://{address}/api/v3.1"));
        self.composio = Some(client);
        self
    }
}
