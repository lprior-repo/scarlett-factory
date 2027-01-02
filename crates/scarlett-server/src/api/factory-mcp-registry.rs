use super::catalogue::{Catalogue, Execution};
use super::{
    Arc, HeaderMap, Request, Response, Server, StatusCode, Value, authorize, json,
    launch_environment, native_json,
};

const ID: &str = "scarlett";
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(in crate::units) struct Hosted(Arc<Server>);

fn test_emit() -> bool {
    launch_environment::var("SCARLETT_DEV").as_deref() == Some("true")
}

fn missing_tool(name: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":format!("Tool with ID '{name}' not found on MCP server '{ID}'")}),
        headers,
    )
}

impl Hosted {
    pub(in crate::units) fn resolve(request: &Request) -> Result<Option<Self>, Response> {
        let Some(server) = request.extensions().get::<Arc<Server>>() else {
            return Ok(None);
        };
        let path = request.uri().path();
        let registered = path == "/api/mcp/v0/servers"
            || path.strip_prefix("/api/mcp/v0/servers/") == Some(ID)
            || path
                .strip_prefix("/api/mcp/")
                .and_then(|suffix| suffix.split_once('/'))
                .is_some_and(|(id, _)| id == ID);
        if !registered {
            return Ok(None);
        }
        authorize(request, server)?;
        Ok(Some(Self(Arc::clone(server))))
    }

    pub(in crate::units) fn route<'a>(&self, request: &'a Request) -> &'a str {
        request
            .uri()
            .path()
            .strip_prefix("/api/mcp/")
            .and_then(|suffix| suffix.split_once('/'))
            .map_or("", |(_, route)| route)
    }

    pub(in crate::units) fn info(&self) -> Value {
        json!({"id":ID,"name":"Scarlett","version_detail":{"version":VERSION,"release_date":self.0.release_date,"is_latest":true},"transports":["streamable-http"],"tasks_capability":false,"events_capability":false})
    }

    pub(in crate::units) fn detail(&self, request: &Request) -> Response {
        let query = request.uri().query().unwrap_or_default();
        if let Some((_, version)) =
            url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "version")
            && !version.is_empty()
            && version != VERSION
        {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("MCP server with ID '{ID}' found, but not version '{version}'. Available version: {VERSION}")}),
                request.headers(),
            );
        }
        native_json(StatusCode::OK, self.info(), request.headers())
    }

    pub(in crate::units) async fn transport(&self, request: Request) -> Response {
        super::transport(request, &self.0).await
    }

    pub(in crate::units) fn no_sse(&self, headers: &HeaderMap) -> Response {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Legacy SSE transport is unavailable for MCP v2 servers"}),
            headers,
        )
    }

    pub(in crate::units) fn get(&self, request: &Request) -> Option<Response> {
        let headers = request.headers();
        let body = match self.route(request) {
            "tools" => Catalogue::new(&self.0, request).registry_tools(),
            "resources" => json!({"resources":[]}),
            "tasks" => json!({"surfaces":[],"tasks":[]}),
            "events" => json!({"events":[],"testEmit":test_emit()}),
            other => {
                let name = other
                    .strip_prefix("tools/")
                    .filter(|name| !name.is_empty() && !name.contains('/'))?;
                let Some(tool) = Catalogue::new(&self.0, request).registry_tool(name) else {
                    return Some(missing_tool(name, headers));
                };
                tool
            }
        };
        Some(native_json(StatusCode::OK, body, headers))
    }

    pub(in crate::units) async fn post(&self, request: Request, body: Option<&Value>) -> Response {
        let headers = request.headers();
        let route = self.route(&request);
        if let Some(name) = route
            .strip_prefix("tools/")
            .and_then(|s| s.strip_suffix("/execute"))
        {
            let catalogue = Catalogue::new(&self.0, &request);
            let args = body.and_then(|input| input.get("data"));
            return match catalogue.execute(name, args).await {
                Ok(Execution::Success(output)) => {
                    native_json(StatusCode::OK, json!({"result":output}), headers)
                }
                Ok(Execution::UnknownTool) => missing_tool(name, headers),
                Ok(Execution::Failure(message)) => native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":message}),
                    headers,
                ),
                Err((code, message)) => native_json(
                    if code == -32602 {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR
                    },
                    json!({"error":message}),
                    headers,
                ),
            };
        }
        let error = match route.split_once('/') {
            Some(("resources", "read")) => {
                return native_json(
                    StatusCode::NOT_IMPLEMENTED,
                    json!({"error":format!("Server '{ID}' does not support reading resources")}),
                    headers,
                );
            }
            Some(("tasks", _)) => "Task not found",
            Some(("events", action)) if !action.ends_with("/emit") || test_emit() => {
                "Event not found"
            }
            _ => "Not Found",
        };
        native_json(StatusCode::NOT_FOUND, json!({"error":error}), headers)
    }
}
