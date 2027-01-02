use super::{HeaderMap, PgPool, ProviderRegistryConfig, Request, RequestAuth, Response, StatusCode, Value, error, json, native_json};
use std::time::Duration;

pub(super) const DEADLINE: Duration = Duration::from_secs(20);
pub(super) const MAX_CONNECTION_BATCH: usize = 100;

pub(super) enum Failure {
    Upstream,
    Storage,
    Missing,
    Invalid(&'static str),
    Unavailable,
    Conflict,
}

impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

pub(super) type Result<T, E = Failure> = std::result::Result<T, E>;

pub(super) fn respond(result: Result<Value>, headers: &HeaderMap) -> Response {
    let (status, message) = match result {
        Ok(value) => return native_json(StatusCode::OK, value, headers),
        Err(Failure::Invalid(reason)) => (StatusCode::BAD_REQUEST, reason),
        Err(Failure::Missing) => (StatusCode::NOT_FOUND, "Provider resource not found"),
        Err(Failure::Storage) => (StatusCode::INTERNAL_SERVER_ERROR, "Error accessing tool provider storage"),
        Err(Failure::Upstream) => (StatusCode::BAD_GATEWAY, "Invalid or unavailable tool provider response"),
        Err(Failure::Unavailable) => (StatusCode::SERVICE_UNAVAILABLE, "Provider adapter unavailable"),
        Err(Failure::Conflict) => (StatusCode::CONFLICT, "Provider connection is being changed"),
    };
    error(status, message, headers)
}

pub(super) async fn bounded<T>(operation: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    match tokio::time::timeout(DEADLINE, operation).await {
        Ok(result) => result,
        Err(_) => Err(Failure::Upstream),
    }
}

pub(super) struct Context<'a> {
    pub pool: &'a PgPool,
    pub auth: &'a RequestAuth,
    pub metadata: &'a Value,
    pub headers: &'a HeaderMap,
    pub extensions: &'a axum::http::Extensions,
}

pub(super) enum Operation<'a> {
    Toolkits,
    Tools(Option<&'a str>),
    Schema(&'a str),
    Health,
    Fields(&'a str),
    Connections(super::query::ConnectionQuery),
    Authorize(&'a Value),
    AuthStatus(&'a str),
    Status(&'a [&'a str], &'a [&'a str]),
}

#[async_trait::async_trait]
pub(super) trait Adapter: Send + Sync {
    async fn request(&self, context: Context<'_>, operation: Operation<'_>) -> Result<Value>;
    async fn revoke(&self, context: Context<'_>, target: &str, toolkit: &str) -> Result<bool>;
    fn supports_revoke(&self) -> bool;
}

pub(super) fn resolve<'a>(config: &'a ProviderRegistryConfig, id: &str) -> Result<&'a dyn Adapter> {
    match id {
        "composio" => config.composio.as_ref().map(|client| client as &dyn Adapter).ok_or(Failure::Unavailable),
        "mcp" => Ok(&super::mcp_adapter::Mcp),
        _ => Err(Failure::Unavailable),
    }
}

pub(super) fn context<'a>(pool: &'a PgPool, auth: &'a RequestAuth, metadata: &'a Value, request: &'a Request) -> Context<'a> {
    Context { pool, auth, metadata, headers: request.headers(), extensions: request.extensions() }
}

pub(super) fn checked_items(body: &Value) -> Result<(Vec<&str>, Vec<&str>)> {
    let items = body.get("items").and_then(Value::as_array).ok_or(Failure::Invalid("Invalid request body"))?;
    if items.len() > MAX_CONNECTION_BATCH {
        return Err(Failure::Invalid("Too many connections in one request"));
    }
    items.iter().map(|item| {
        let invalid = Failure::Invalid("Invalid request body");
        let id = item.get("connectionId").and_then(Value::as_str).ok_or(invalid)?;
        let toolkit = item.get("toolkit").and_then(Value::as_str).ok_or(Failure::Invalid("Invalid request body"))?;
        Ok((id, toolkit))
    }).collect::<Result<Vec<_>>>().map(|pairs| pairs.into_iter().unzip())
}

pub(super) fn health(result: Result<()>) -> Result<Value> {
    match result {
        Ok(()) => Ok(json!({"ok":true})),
        Err(Failure::Upstream) => Ok(json!({"ok":false,"message":"Provider did not respond successfully"})),
        Err(other) => Err(other),
    }
}
