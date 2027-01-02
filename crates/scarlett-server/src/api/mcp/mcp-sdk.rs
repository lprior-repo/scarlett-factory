use super::{Request, Response, Server, header};
use super::catalogue::Catalogue;
use super::project::{Scope, ScopeError};
use super::protocol::BODY_LIMIT;
use axum::{body::Body, response::IntoResponse};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use std::{path::PathBuf, sync::Arc};

pub(super) fn accepts(request: &Request) -> bool {
    let headers = request.headers();
    !headers.contains_key("mcp-method") && headers.get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            let has = |media| value.split(',').any(|part| part.trim() == media);
            has("application/json") && has("text/event-stream")
        })
}

struct HostedTools {
    catalogue: Arc<Catalogue>,
    scope: Result<Scope, ScopeError>,
    artifact_store: Option<PathBuf>,
}

pub(super) async fn serve(request: Request, server: &Server) -> Response {
    let catalogue = Arc::new(Catalogue::new(server, &request));
    let scope = Scope::requested(&request);
    let artifact_store = server.settings.host.artifact_store.clone();
    let config = StreamableHttpServerConfig::default()
        .disable_allowed_hosts()
        .with_legacy_session_mode(false)
        .with_max_request_body_bytes(BODY_LIMIT);
    let service = StreamableHttpService::new(
        move || Ok(HostedTools {
            catalogue: Arc::clone(&catalogue),
            scope: scope.clone(),
            artifact_store: artifact_store.clone(),
        }),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    service.handle(request).await.map(Body::new).into_response()
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, ErrorData> {
    serde_json::from_value(value).map_err(|_| internal())
}

fn internal() -> ErrorData {
    ErrorData::internal_error("Invalid MCP result", None)
}

fn leaf_error(code: i64, message: String) -> ErrorData {
    ErrorData::new(ErrorCode(i32::try_from(code).map_or(-32603, |number| number)), message, None)
}

fn scope_error(error: ScopeError) -> ErrorData {
    let (code, message) = match error {
        ScopeError::AuthRequired => (-32001, "unauthorized"),
        ScopeError::NoProject => (-32602, "Select a project with X-Scarlett-Project."),
        ScopeError::UnknownProject => (-32602, "Project not found"),
        ScopeError::NoDatabase => (-32603, "Project data is unavailable"),
    };
    leaf_error(code, message.to_owned())
}

impl HostedTools {
    async fn scope(&self) -> Result<Scope, ErrorData> {
        self.scope.clone().map_err(scope_error)?.verify().await.map_err(scope_error)
    }
}

fn first_page(page: Option<PaginatedRequestParams>) -> Result<(), ErrorData> {
    if page.is_some_and(|page| page.cursor.is_some()) {
        return Err(ErrorData::invalid_params("Invalid cursor", None));
    }
    Ok(())
}

impl ServerHandler for HostedTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
            .with_protocol_version(ProtocolVersion::V_2025_11_25)
            .with_server_info(Implementation::new("Scarlett", super::registry::VERSION))
    }

    async fn list_tools(&self, page: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>)
        -> Result<ListToolsResult, ErrorData>
    {
        first_page(page)?;
        decode(self.catalogue.tools())
    }

    async fn call_tool(&self, request: CallToolRequestParams, _: RequestContext<RoleServer>)
        -> Result<CallToolResponse, ErrorData>
    {
        self.scope().await?;
        let params = serde_json::json!({"name":request.name, "arguments":request.arguments.map_or_else(JsonObject::new, |args| args)});
        let result = self.catalogue.call(params.as_object()).await
            .map_err(|(code, message)| leaf_error(code, message))?;
        decode::<CallToolResult>(result).map(Into::into)
    }

    async fn list_resources(&self, page: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>)
        -> Result<ListResourcesResult, ErrorData>
    {
        first_page(page)?;
        let result = super::resources::list(&self.scope().await?, self.artifact_store.clone())
            .await.map_err(|error| ErrorData::internal_error(error.message(), None))?;
        decode(result)
    }

    async fn read_resource(&self, request: ReadResourceRequestParams, _: RequestContext<RoleServer>)
        -> Result<ReadResourceResponse, ErrorData>
    {
        let result = super::resources::read(&self.scope().await?, &request.uri, self.artifact_store.clone())
            .await.map_err(|error| ErrorData::invalid_params(error.message(), None))?;
        decode::<ReadResourceResult>(result).map(Into::into)
    }
}
