use super::catalogue::{Catalogue, Execution};
use super::events::{self, Subscription};
use super::project::{Scope, ScopeError};
use super::resources;
use super::tasks::{DEFAULT_LIMIT, SURFACE, Tasks};
use super::{
    Arc, HeaderMap, Request, Response, Server, StatusCode, Value, authorize, json,
    launch_environment, native_json,
};
use crate::spa::percent_decode;
use futures_util::stream::{self, StreamExt};
use scarlett_runtime::pg::mcp_server::TaskFilter;

pub(super) const ID: &str = "scarlett";
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(in crate::units) struct Hosted(Arc<Server>);

pub(super) fn dev_emit() -> bool {
    launch_environment::var("SCARLETT_DEV").as_deref() == Some("true")
}

pub(in crate::units) fn emit_allowed(request: &Request) -> bool {
    request
        .extensions()
        .get::<Arc<Server>>()
        .map_or_else(dev_emit, |server| server.settings.host.test_emit)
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

    /// Every REST surface that reads project-bound data is admitted here,
    /// before any hosted handler runs. Handlers receive the verified scope
    /// instead of resolving project identity a second time.
    pub(in crate::units) fn needs_scope(&self, request: &Request) -> bool {
        let path = request.uri().path();
        if path == "/api/mcp/v0/servers" {
            return true;
        }
        if path
            .strip_prefix("/api/mcp/v0/servers/")
            .is_some_and(|id| !id.is_empty())
        {
            return true;
        }
        match self.route(request) {
            "resources" | "tasks" | "events" => true,
            route => {
                route.starts_with("resources/")
                    || route.starts_with("tasks/")
                    || route.starts_with("events/")
                    || (request.method() == axum::http::Method::POST
                        && route.starts_with("tools/")
                        && route.ends_with("/execute"))
            }
        }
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
        let mut info = json!({
            "id":ID,
            "name":"Scarlett",
            "version_detail":{
                "version":VERSION,
                "release_date":self.0.release_date,
                "is_latest":true
            },
            "transports":["streamable-http","sse"],
            "events_capability":true
        });
        if !self.0.settings.read_only {
            info["tasks_capability"] = json!(true);
        }
        info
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

    pub(in crate::units) async fn open_legacy_stream(&self, request: Request) -> Response {
        super::legacy_sse::open(request, &self.0).await
    }

    pub(in crate::units) async fn submit_legacy_message(&self, request: Request) -> Response {
        super::legacy_sse::submit(request, &self.0).await
    }

    fn tasks(&self, scope: Scope, catalogue: &Catalogue) -> Tasks {
        let principal = scope.identity();
        Tasks {
            scope,
            invoker: catalogue.invoker(),
            principal,
        }
    }

    pub(in crate::units) async fn get(
        &self,
        request: Request,
        scope: Option<Scope>,
    ) -> Option<Response> {
        let headers = request.headers();
        let catalogue = Catalogue::new(&self.0, &request);
        let body = match self.route(&request) {
            "tools" => catalogue.registry_tools(),
            "resources" => {
                let Some(scope) = scope else {
                    return Some(ScopeError::NoProject.rest(&request));
                };
                let root = self.0.settings.host.artifact_store.clone();
                match resources::list(&scope, root).await {
                    Ok(body) => body,
                    Err(error) => return Some(failed(error.status(), error.message(), headers)),
                }
            }
            "tasks" if catalogue.offers(SURFACE) => {
                let Some(scope) = scope else {
                    return Some(ScopeError::NoProject.rest(&request));
                };
                let tasks = self.tasks(scope, &catalogue);
                let query = request.uri().query().unwrap_or_default();
                let pairs = url::form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>();
                let value = |name: &str| {
                    pairs
                        .iter()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.as_ref())
                };
                let filter = TaskFilter {
                    limit: value("limit")
                        .and_then(|limit| limit.trim().parse::<f64>().ok())
                        .map(|limit| limit as i64)
                        .unwrap_or(DEFAULT_LIMIT),
                    cursor: value("cursor"),
                    status: value("status"),
                    surface: value("surface"),
                    principal_key: None,
                    client_label: value("client"),
                    task_key: value("key"),
                };
                match tasks.list(filter).await {
                    Ok(body) => body,
                    Err(error) => {
                        let (status, message) = error.rest();
                        return Some(failed(status, message, headers));
                    }
                }
            }
            "tasks" => json!({"surfaces":[],"tasks":[]}),
            "events" => {
                json!({"events":events::descriptors(true),"testEmit":self.0.settings.host.test_emit})
            }
            other => {
                let name = other
                    .strip_prefix("tools/")
                    .filter(|name| !name.is_empty() && !name.contains('/'))?;
                let Some(tool) = catalogue.registry_tool(name) else {
                    return Some(failed(
                        StatusCode::NOT_FOUND,
                        format!("Tool with ID '{name}' not found on MCP server '{ID}'"),
                        headers,
                    ));
                };
                tool
            }
        };
        Some(native_json(StatusCode::OK, body, headers))
    }

    pub(in crate::units) async fn post(
        &self,
        request: Request,
        body: Option<&Value>,
        scope: Option<Scope>,
    ) -> Response {
        let segments = self.route(&request).split('/').collect::<Vec<_>>();
        let (area, name, action) = match segments[..] {
            [area, action] => (area, "", action),
            [area, name, action] => (area, name, action),
            _ => return failed(StatusCode::NOT_FOUND, "Not Found", request.headers()),
        };
        let Some(name) = percent_decode(name).map(|name| name.into_owned()) else {
            return failed(StatusCode::BAD_REQUEST, "Invalid path", request.headers());
        };
        let (area, action) = (area.to_owned(), action.to_owned());
        let body = body.unwrap_or(&Value::Null);
        match area.as_str() {
            "tools" => self.execute(request, &name, body).await,
            "resources" => self.read_resource(request, body, scope).await,
            "events" => self.event(request, &name, &action, body, scope).await,
            "tasks" => self.task(request, &name, &action, body, scope).await,
            _ => failed(StatusCode::NOT_FOUND, "Not Found", request.headers()),
        }
    }

    async fn execute(&self, request: Request, name: &str, body: &Value) -> Response {
        let headers = request.headers();
        let catalogue = Catalogue::new(&self.0, &request);
        match catalogue.execute(name, body.get("data")).await {
            Ok(Execution::Success(output)) => {
                native_json(StatusCode::OK, json!({"result":output}), headers)
            }
            Ok(Execution::UnknownTool) => failed(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Unknown tool: {name}"),
                headers,
            ),
            Ok(Execution::Failure(message)) => {
                failed(StatusCode::INTERNAL_SERVER_ERROR, message, headers)
            }
            Err((-32602, message)) => failed(StatusCode::BAD_REQUEST, message, headers),
            Err((_, message)) => failed(StatusCode::INTERNAL_SERVER_ERROR, message, headers),
        }
    }

    async fn read_resource(
        &self,
        request: Request,
        body: &Value,
        scope: Option<Scope>,
    ) -> Response {
        let Some(scope) = scope else {
            return ScopeError::NoProject.rest(&request);
        };
        let uri = body["uri"].as_str().unwrap_or_default();
        let root = self.0.settings.host.artifact_store.clone();
        match resources::read(&scope, uri, root).await {
            Ok(body) => native_json(StatusCode::OK, body, request.headers()),
            Err(error) => failed(error.status(), error.message(), request.headers()),
        }
    }

    async fn event(
        &self,
        request: Request,
        name: &str,
        action: &str,
        body: &Value,
        scope: Option<Scope>,
    ) -> Response {
        let headers = request.headers();
        let Some(scope) = scope else {
            return ScopeError::NoProject.rest(&request);
        };
        let subscription = Subscription {
            name,
            arguments: body.get("arguments"),
            cursor: body["cursor"].as_str(),
            max_age_ms: None,
        };
        let log = &self.0.events;
        let reply = match action {
            "stream" => match events::stream(log, &scope, &subscription).await {
                Ok(frames) => {
                    let connected = stream::iter([": connected\n\n".to_owned()]);
                    return events::sse(
                        headers,
                        connected
                            .chain(frames.map(|frame| format!("data: {}\n\n", frame.studio()))),
                    );
                }
                Err(error) => Err(error),
            },
            "emit" => log
                .emit(name, &scope.project, body["data"].clone())
                .map(|occurrence| json!({"occurrence":occurrence})),
            _ => {
                let limit = body["maxEvents"].as_f64().map(|limit| limit as usize);
                events::poll(log, &scope, &subscription, limit).await
            }
        };
        match reply {
            Ok(body) => native_json(StatusCode::OK, body, headers),
            Err(error) => {
                let (status, message) = error.rest();
                failed(status, message, headers)
            }
        }
    }

    async fn task(
        &self,
        request: Request,
        key: &str,
        action: &str,
        body: &Value,
        scope: Option<Scope>,
    ) -> Response {
        let headers = request.headers();
        let catalogue = Catalogue::new(&self.0, &request);
        if !catalogue.offers(SURFACE) {
            return failed(StatusCode::NOT_FOUND, "Task not found", headers);
        }
        let Some(scope) = scope else {
            return ScopeError::NoProject.rest(&request);
        };
        let tasks = self.tasks(scope, &catalogue);
        let done = |()| json!({"success":true});
        let reply = match action {
            "find" => {
                tasks
                    .find(body["taskId"].as_str().unwrap_or_default())
                    .await
            }
            "cancel" => tasks.cancel(key).await.map(done),
            _ => tasks.answer(key, &body["inputResponses"]).await.map(done),
        };
        match reply {
            Ok(body) => native_json(StatusCode::OK, body, headers),
            Err(error) => {
                let (status, message) = error.rest();
                failed(status, message, headers)
            }
        }
    }
}

fn failed(status: StatusCode, message: impl Into<String>, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message.into()}), headers)
}
