use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    BoxFuture, PortError,
    scope::{ProjectScope, TrustedScope, trusted_scope},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    pub id: String,
    pub name: String,
    pub is_configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_options_schema: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Installation {
    pub id: String,
    pub platform: String,
    pub agent_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConnectResult {
    Oauth {
        authorization_url: String,
        installation_id: String,
    },
    DeepLink {
        url: String,
        installation_id: String,
    },
    Immediate {
        installation_id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAccess {
    Owner,
    CodeDefined,
    Missing,
}

pub trait AgentAccessPort: Send + Sync + 'static {
    fn access(
        &self,
        scope: ProjectScope,
        user_id: String,
        agent_id: String,
        write: bool,
    ) -> BoxFuture<Result<AgentAccess, PortError>>;
}

pub trait ChannelProvider: Send + Sync + 'static {
    fn id(&self) -> &str;

    fn info(&self) -> Option<PlatformInfo> {
        None
    }

    fn can_connect(&self) -> bool {
        true
    }

    fn can_disconnect(&self) -> bool {
        true
    }

    fn connect(
        &self,
        scope: ProjectScope,
        agent_id: String,
        options: Option<Value>,
        store: Arc<dyn InstallationStore>,
    ) -> BoxFuture<Result<ConnectResult, PortError>>;

    fn disconnect(
        &self,
        scope: ProjectScope,
        agent_id: String,
    ) -> BoxFuture<Result<(), PortError>>;

    fn reconcile(
        &self,
        store: Arc<dyn InstallationStore>,
        scope: ProjectScope,
        agent_id: String,
    ) -> BoxFuture<Result<Option<Installation>, PortError>> {
        let _ = (store, scope, agent_id);
        Box::pin(async { Ok(None) })
    }
}

pub trait InstallationStore: Send + Sync + 'static {
    fn list(
        &self,
        scope: ProjectScope,
        platform: String,
    ) -> BoxFuture<Result<Vec<Installation>, PortError>>;

    fn upsert(&self, scope: ProjectScope, installation: Installation) -> BoxFuture<Result<(), PortError>>;

    fn delete(
        &self,
        scope: ProjectScope,
        platform: String,
        agent_id: String,
    ) -> BoxFuture<Result<(), PortError>>;
}

pub trait ChannelRegistry: Send + Sync + 'static {
    fn providers(&self) -> BoxFuture<Result<Vec<Arc<dyn ChannelProvider>>, PortError>>;
}

#[derive(Clone)]
pub struct Service {
    pub registry: Arc<dyn ChannelRegistry>,
    pub agents: Arc<dyn AgentAccessPort>,
    pub installations: Arc<dyn InstallationStore>,
}

pub fn router(service: Service) -> Router {
    Router::new()
        .route("/api/channels/platforms", get(platforms))
        .route("/api/channels/{platform}/installations", get(installations))
        .route("/api/channels/{platform}/connect", post(connect))
        .route(
            "/api/channels/{platform}/{agent_id}/reconcile",
            post(reconcile),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/disconnect",
            post(disconnect),
        )
        .with_state(service)
}

async fn provider(
    service: &Service,
    platform: &str,
) -> Result<Arc<dyn ChannelProvider>, PortError> {
    let channels = service.registry.providers().await?;
    let available = channels
        .iter()
        .map(|channel| channel.id().to_owned())
        .collect::<Vec<_>>();
    channels
        .into_iter()
        .find(|channel| channel.id() == platform)
        .ok_or_else(|| {
            PortError::not_found(format!(
                "Channel \"{platform}\" is not registered. Available: {}",
                if available.is_empty() {
                    "none".to_owned()
                } else {
                    available.join(", ")
                }
            ))
        })
}

async fn authorize(
    service: &Service,
    scope: &TrustedScope,
    agent_id: &str,
    action: &str,
) -> Result<(), PortError> {
    let access = service
        .agents
        .access(
            scope.project.clone(),
            scope.principal.user_id().to_owned(),
            agent_id.to_owned(),
            true,
        )
        .await?;
    match access {
        AgentAccess::Owner | AgentAccess::CodeDefined => Ok(()),
        AgentAccess::Missing if action == "disconnect" => {
            if scope.principal.can("channels:write") {
                Ok(())
            } else {
                Err(PortError::not_found("Not found"))
            }
        }
        AgentAccess::Missing => Err(PortError::not_found(format!(
            "Agent \"{agent_id}\" not found"
        ))),
    }
}

async fn platforms(State(service): State<Service>, request: Request) -> Response {
    if let Err(error) = trusted_scope(&request) {
        return error.into_response();
    }
    match service.registry.providers().await {
        Ok(channels) => Json(
            channels
                .iter()
                .map(|channel| {
                    channel.info().unwrap_or_else(|| PlatformInfo {
                        id: channel.id().to_owned(),
                        name: capitalize(channel.id()),
                        is_configured: true,
                        connect_options_schema: None,
                    })
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => error.into_response(),
    }
}

async fn installations(
    State(service): State<Service>,
    Path(platform): Path<String>,
    request: Request,
) -> Response {
    let scope = match trusted_scope(&request) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = provider(&service, &platform).await {
        return error.into_response();
    }
    match service
        .installations
        .list(scope.project, platform)
        .await
    {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => error.into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectBody {
    agent_id: String,
    options: Option<Value>,
}

async fn connect(
    State(service): State<Service>,
    Path(platform): Path<String>,
    request: Request,
) -> Response {
    let scope = match trusted_scope(&request) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    let channel = match provider(&service, &platform).await {
        Ok(channel) => channel,
        Err(error) => return error.into_response(),
    };
    let body = match axum::body::to_bytes(request.into_body(), 4_718_592).await {
        Ok(body) => body,
        Err(_) => {
            return PortError::new(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large")
                .into_response();
        }
    };
    let body: ConnectBody = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(error) => return PortError::bad_request(error.to_string()).into_response(),
    };
    if body.agent_id.is_empty() {
        return PortError::bad_request("agentId is required").into_response();
    }
    if !channel.can_connect() {
        return PortError::bad_request(format!(
            "Channel \"{platform}\" does not support programmatic connection"
        ))
        .into_response();
    }
    if let Err(error) = authorize(&service, &scope, &body.agent_id, "connect").await {
        return error.into_response();
    }
    match channel
        .connect(
            scope.project,
            body.agent_id,
            body.options,
            service.installations.clone(),
        )
        .await
    {
        Ok(result) => Json(result).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn reconcile(
    State(service): State<Service>,
    Path((platform, agent_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match trusted_scope(&request) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    let channel = match provider(&service, &platform).await {
        Ok(channel) => channel,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = authorize(&service, &scope, &agent_id, "connect").await {
        return error.into_response();
    }
    match channel
        .reconcile(service.installations.clone(), scope.project, agent_id)
        .await
    {
        Ok(result) => Json(result).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn disconnect(
    State(service): State<Service>,
    Path((platform, agent_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match trusted_scope(&request) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    let channel = match provider(&service, &platform).await {
        Ok(channel) => channel,
        Err(error) => return error.into_response(),
    };
    if !channel.can_disconnect() {
        return PortError::bad_request(format!(
            "Channel \"{platform}\" does not support programmatic disconnection"
        ))
        .into_response();
    }
    if let Err(error) = authorize(&service, &scope, &agent_id, "disconnect").await {
        return error.into_response();
    }
    match channel.disconnect(scope.project.clone(), agent_id.clone()).await {
        Ok(()) => match service
            .installations
            .delete(scope.project, platform, agent_id)
            .await
        {
            Ok(()) => Json(serde_json::json!({"success": true})).into_response(),
            Err(error) => error.into_response(),
        },
        Err(error) => error.into_response(),
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub struct StaticRegistry(pub BTreeMap<String, Arc<dyn ChannelProvider>>);

pub struct UnsupportedProvider {
    pub id: String,
    pub name: Option<String>,
    pub connect_options_schema: Option<Value>,
}

impl ChannelProvider for UnsupportedProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn can_connect(&self) -> bool {
        false
    }

    fn can_disconnect(&self) -> bool {
        false
    }

    fn info(&self) -> Option<PlatformInfo> {
        Some(PlatformInfo {
            id: self.id.clone(),
            name: self.name.clone().unwrap_or_else(|| capitalize(&self.id)),
            is_configured: true,
            connect_options_schema: self.connect_options_schema.clone(),
        })
    }

    fn connect(
        &self,
        _scope: ProjectScope,
        _agent_id: String,
        _options: Option<Value>,
        _store: Arc<dyn InstallationStore>,
    ) -> BoxFuture<Result<ConnectResult, PortError>> {
        let message = format!(
            "Channel \"{}\" does not support programmatic connection",
            self.id
        );
        Box::pin(async move { Err(PortError::bad_request(message)) })
    }

    fn disconnect(
        &self,
        _scope: ProjectScope,
        _agent_id: String,
    ) -> BoxFuture<Result<(), PortError>> {
        let message = format!(
            "Channel \"{}\" does not support programmatic disconnection",
            self.id
        );
        Box::pin(async move { Err(PortError::bad_request(message)) })
    }
}

impl ChannelRegistry for StaticRegistry {
    fn providers(&self) -> BoxFuture<Result<Vec<Arc<dyn ChannelProvider>>, PortError>> {
        let providers = self.0.values().cloned().collect();
        Box::pin(async move { Ok(providers) })
    }
}
