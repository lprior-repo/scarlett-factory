use super::{PgPool, RequestAuth, Value, json};
use super::adapter::{self, Adapter, Context, Failure, Operation, Result};
use super::query::ConnectionQuery;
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
struct CatalogEntry {
    slug: String,
    name: String,
    description: Option<String>,
    toolkit: Option<Toolkit>,
    meta: Option<CatalogMeta>,
}

#[derive(Deserialize)]
struct CatalogMeta {
    logo: Option<String>,
    description: Option<String>,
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
        let base = self.endpoint.as_deref().map_or(base, |value| value);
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
            user_id: auth.existing.map_or(auth.owner, |id| id),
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

    async fn authorize(&self, pool: &PgPool, auth: Authorization<'_>) -> Result<Value> {
        if let Some(existing) = auth.existing {
            auth.check_owner(pool, existing).await?;
        }
        let link = self.link(&auth).await?;
        auth.save(pool, &link.connected_account_id).await?;
        Ok(json!({"authId":link.connected_account_id,"url":link.redirect_url}))
    }

}

#[async_trait::async_trait]
impl Adapter for Client {
    async fn request(&self, context: Context<'_>, operation: Operation<'_>) -> Result<Value> {
        match operation {
            Operation::Toolkits => self.catalog("toolkits", None).await,
            Operation::Tools(toolkit) => self.catalog("tools", toolkit).await,
            Operation::Schema(slug) => self.schema(slug).await,
            Operation::Health => adapter::health(self.probe().await),
            Operation::Fields(toolkit) => self.fields(toolkit).await,
            Operation::Connections(query) => self.list(context.pool, context.auth, query).await,
            Operation::Authorize(body) => self.authorize(context.pool, authorization(&context, body)?).await,
            Operation::AuthStatus(id) => self.poll(context.pool, context.auth, id).await,
            Operation::Status(ids, toolkits) => self.statuses(context.pool, context.auth, ids, toolkits).await,
        }
    }

    async fn revoke(&self, _: Context<'_>, target: &str, _: &str) -> Result<bool> {
        if !valid_id(target) {
            return Err(Failure::Upstream);
        }
        let response = self.http.delete(self.url(&format!("connected_accounts/{target}"))?)
            .send().await.map_err(|_| Failure::Upstream)?;
        if response.status().is_success() || response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(true);
        }
        Err(Failure::Upstream)
    }

    fn supports_revoke(&self) -> bool {
        true
    }
}

impl Client {
    async fn probe(&self) -> Result<()> {
        let mut url = self.url("toolkits")?;
        url.query_pairs_mut().append_pair("limit", "1");
        let _: Page<Toolkit> = self.send(self.http.get(url)).await?;
        Ok(())
    }

    async fn catalog(&self, path: &str, toolkit: Option<&str>) -> Result<Value> {
        let mut url = self.url(path)?;
        url.query_pairs_mut().append_pair("limit", "200");
        if let Some(toolkit) = toolkit {
            url.query_pairs_mut().append_pair("toolkit_slug", toolkit);
        }
        let page: Page<CatalogEntry> = self.send(self.http.get(url)).await?;
        if page.items.len() > 200 {
            return Err(Failure::Upstream);
        }
        let data = page.items.into_iter().map(CatalogEntry::into_wire).collect::<Result<Vec<_>>>()?;
        Ok(json!({"data":data,"pagination":{"hasMore":page.next_cursor.is_some_and(|cursor| !cursor.is_empty())}}))
    }

    async fn schema(&self, slug: &str) -> Result<Value> {
        if !valid_id(slug) {
            return Err(Failure::Missing);
        }
        let request = self.http.get(self.url(&format!("tools/{slug}"))?);
        let mut tool: Value = self.send(request).await?;
        if tool.get("slug").and_then(Value::as_str) != Some(slug) {
            return Err(Failure::Upstream);
        }
        let schema = tool.get_mut("input_parameters").filter(|value| value.is_object()).ok_or(Failure::Upstream)?;
        Ok(schema.take())
    }

    async fn fields(&self, toolkit: &str) -> Result<Value> {
        let fields = self.config(toolkit).await?.expected_input_fields.into_iter()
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

impl CatalogEntry {
    fn into_wire(self) -> Result<Value> {
        if !valid_id(&self.slug) || self.name.is_empty() {
            return Err(Failure::Upstream);
        }
        let mut item = json!({"slug":self.slug,"name":self.name});
        let meta = self.meta;
        if let Some(description) = self.description.or_else(|| meta.as_ref().and_then(|m| m.description.clone())) {
            item["description"] = json!(description);
        }
        if let Some(icon) = meta.and_then(|m| m.logo) {
            item["icon"] = json!(icon);
        }
        if let Some(toolkit) = self.toolkit {
            item["toolkit"] = json!(toolkit.slug);
        }
        Ok(item)
    }
}

fn authorization<'a>(context: &Context<'a>, body: &'a Value) -> Result<Authorization<'a>> {
    let toolkit = body["toolkit"].as_str().filter(|toolkit| valid_id(toolkit)).ok_or(Failure::Invalid("Invalid toolkit"))?;
    let scope = body["scope"].as_str().or_else(|| context.metadata["defaultScope"].as_str()).map_or("per-author", |value| value);
    let owner = match scope {
        "per-author" => context.auth.user_id.as_str(),
        "shared" => "shared",
        _ => return Err(Failure::Invalid("Cannot authorize caller-supplied connection: request context has no resourceId")),
    };
    let project = context.auth.project_id.ok_or(Failure::Invalid("Project required"))?;
    Ok(Authorization {
        org: &context.auth.org_id,
        project,
        owner,
        scope,
        toolkit,
        existing: body["connectionId"].as_str().filter(|id| !id.is_empty()),
        label: body["label"].as_str().map(str::trim).filter(|label| !label.is_empty()),
        fields: body["config"].as_object().filter(|fields| !fields.is_empty()),
        shared: context.metadata.get("sharedConnections").filter(|value| scope == "shared" && value.is_object()),
    })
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
