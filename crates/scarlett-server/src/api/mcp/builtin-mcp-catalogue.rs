use super::super::contract::{ApiPrincipal, ProjectScope};
use super::{
    Server, flag,
    project::{McpProject, Scope},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, header},
};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

type RpcResult = Result<Value, (i64, String)>;

const RESERVED: [char; 5] = ['/', '\\', '%', '?', '#'];
pub(super) const TOO_LARGE: &str = "Tool result too large";

pub(super) struct WorkflowStart {
    pub(super) workflow_id: String,
    pub(super) body: Value,
}

pub(super) fn segment(id: &str) -> String {
    url::form_urlencoded::byte_serialize(id.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn start_body(args: &Map<String, Value>) -> Value {
    args.get("inputData")
        .map_or_else(|| json!({}), |data| json!({"inputData":data}))
}

pub(super) enum Execution {
    Success(Value),
    Failure(String),
    UnknownTool,
}

struct Operation {
    name: &'static str,
    group: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
    write: bool,
}

const OPS: &[Operation] = &[
    Operation {
        name: "list_agents",
        group: "agents",
        description: "List available agents.",
        required: &[],
        optional: &["query"],
        write: false,
    },
    Operation {
        name: "get_agent",
        group: "agents",
        description: "Inspect an agent by ID.",
        required: &["agentId"],
        optional: &[],
        write: false,
    },
    Operation {
        name: "call_agent",
        group: "agents",
        description: "Send a message to an agent.",
        required: &["agentId", "message"],
        optional: &["threadId", "resourceId"],
        write: true,
    },
    Operation {
        name: "list_workflows",
        group: "workflows",
        description: "List available workflows.",
        required: &[],
        optional: &["query"],
        write: false,
    },
    Operation {
        name: "get_workflow",
        group: "workflows",
        description: "Inspect a workflow and its schemas.",
        required: &["workflowId"],
        optional: &[],
        write: false,
    },
    Operation {
        name: "start_workflow",
        group: "workflows",
        description: "Start a new workflow run.",
        required: &["workflowId"],
        optional: &["inputData", "runId"],
        write: true,
    },
    Operation {
        name: "get_workflow_run",
        group: "workflows",
        description: "Read the persisted status and result of a workflow run.",
        required: &["workflowId", "runId"],
        optional: &["fields"],
        write: false,
    },
    Operation {
        name: "cancel_workflow_run",
        group: "workflows",
        description: "Cancel an active workflow run.",
        required: &["workflowId", "runId"],
        optional: &[],
        write: true,
    },
    Operation {
        name: "resume_workflow_run",
        group: "workflows",
        description: "Continue a suspended workflow run.",
        required: &["workflowId", "runId"],
        optional: &["step", "resumeData"],
        write: true,
    },
    Operation {
        name: "list_tools",
        group: "tools",
        description: "List available native tools.",
        required: &[],
        optional: &["query"],
        write: false,
    },
    Operation {
        name: "get_tool",
        group: "tools",
        description: "Read the input schema for a tool.",
        required: &["toolId"],
        optional: &[],
        write: false,
    },
    Operation {
        name: "call_tool",
        group: "tools",
        description: "Execute a native tool with its input data.",
        required: &["toolId"],
        optional: &["data"],
        write: true,
    },
];

fn free_form(key: &str) -> bool {
    matches!(key, "data" | "inputData" | "resumeData")
}
fn invalid() -> (i64, String) {
    (-32602, "Invalid params".to_owned())
}

impl Operation {
    fn definition(&self) -> Value {
        let properties: Map<_, _> = self
            .required
            .iter()
            .chain(self.optional)
            .map(|&key| {
                (
                    key.to_owned(),
                    if free_form(key) {
                        json!({})
                    } else {
                        json!({"type":"string"})
                    },
                )
            })
            .collect();
        json!({"name":self.name,"description":self.description,"inputSchema":{"type":"object","properties":properties,"required":self.required,"additionalProperties":false}})
    }

    fn describe(&self) -> Value {
        let mut info = self.definition();
        info["annotations"] =
            json!({"readOnlyHint":!self.write,"destructiveHint":self.name=="cancel_workflow_run"});
        info
    }

    fn registry_info(&self) -> Value {
        let mut info = self.definition();
        info["id"] = json!(self.name);
        info
    }

    fn validate(&self, args: &Map<String, Value>) -> Result<(), (i64, String)> {
        if self.required.iter().any(|key| !args.contains_key(*key)) {
            return Err(invalid());
        }
        for (key, value) in args {
            if !self.required.contains(&key.as_str()) && !self.optional.contains(&key.as_str()) {
                return Err(invalid());
            }
            if free_form(key) {
                continue;
            }
            let text = value.as_str().ok_or_else(invalid)?;
            if key.ends_with("Id")
                && (text.is_empty() || text.len() > 512 || matches!(text, "." | ".."))
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

pub(super) struct Catalogue {
    invoker: Invoker,
    groups: Vec<&'static str>,
    read_only: bool,
}

impl Catalogue {
    pub(super) fn new(server: &Server, request: &Request) -> Self {
        let mut groups = vec!["agents", "workflows", "tools"];
        let mut read_only = server.settings.read_only;
        let mut narrow = |key: &str, value: &str| match key {
            "toolsets" => {
                groups.retain(|group| value.split(',').any(|entry| entry.trim() == *group))
            }
            "readonly" => read_only |= flag(value),
            _ => (),
        };
        for (key, value) in
            url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        {
            narrow(&key, &value);
        }
        for key in ["toolsets", "readonly"] {
            for value in request.headers().get_all(format!("x-mcp-{key}")) {
                narrow(key, value.to_str().unwrap_or_default());
            }
        }
        Self {
            invoker: Invoker {
                routes: server.routes.clone(),
                project: Scope::requested(request).ok().map(|scope| scope.project),
                principal: request.extensions().get::<ApiPrincipal>().cloned(),
                scope: request.extensions().get::<ProjectScope>().cloned(),
            },
            groups,
            read_only,
        }
    }

    pub(super) fn restricted_to(mut self, opened: &Self) -> Self {
        self.groups.retain(|group| opened.groups.contains(group));
        self.read_only |= opened.read_only;
        self
    }

    fn offered(&self) -> impl Iterator<Item = &'static Operation> + '_ {
        OPS.iter()
            .filter(|op| self.groups.contains(&op.group) && !(self.read_only && op.write))
    }

    pub(super) fn offers(&self, name: &str) -> bool {
        self.offered().any(|op| op.name == name)
    }

    pub(super) fn invoker(&self) -> Invoker {
        self.invoker.clone()
    }

    pub(super) fn workflow_start(
        &self,
        params: &Map<String, Value>,
    ) -> Result<Option<WorkflowStart>, (i64, String)> {
        let Some(op) = self
            .offered()
            .find(|op| op.name == "start_workflow" && params.get("name") == Some(&json!(op.name)))
        else {
            return Ok(None);
        };
        let args = params
            .get("arguments")
            .and_then(Value::as_object)
            .ok_or_else(invalid)?;
        op.validate(args)?;
        if args.contains_key("runId") {
            return Ok(None);
        }
        let workflow_id = args["workflowId"].as_str().ok_or_else(invalid)?;
        if workflow_id.contains(RESERVED) {
            return Err(invalid());
        }
        Ok(Some(WorkflowStart {
            workflow_id: workflow_id.to_owned(),
            body: start_body(args),
        }))
    }

    pub(super) fn tools(&self) -> Value {
        json!({"tools":self.offered().map(Operation::describe).collect::<Vec<_>>()})
    }

    pub(super) fn registry_tools(&self) -> Value {
        json!({"tools":self.offered().map(Operation::registry_info).collect::<Vec<_>>()})
    }

    pub(super) fn registry_tool(&self, name: &str) -> Option<Value> {
        self.offered()
            .find(|op| op.name == name)
            .map(Operation::registry_info)
    }

    pub(super) async fn call(&self, params: Option<&Map<String, Value>>) -> RpcResult {
        let params = params.ok_or_else(invalid)?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        match self.execute(name, params.get("arguments")).await? {
            Execution::UnknownTool => Err((-32602, format!("Unknown tool: {name}"))),
            Execution::Failure(text) => {
                Ok(json!({"isError":true,"content":[{"type":"text","text":text}]}))
            }
            Execution::Success(value) => {
                let mut reply =
                    json!({"isError":false,"content":[{"type":"text","text":value.to_string()}]});
                if value.is_object() {
                    reply["structuredContent"] = value;
                }
                Ok(reply)
            }
        }
    }

    pub(super) async fn execute(
        &self,
        name: &str,
        arguments: Option<&Value>,
    ) -> Result<Execution, (i64, String)> {
        let Some(op) = self.offered().find(|op| op.name == name) else {
            return Ok(Execution::UnknownTool);
        };
        let empty = Map::new();
        let args = match arguments {
            Some(v) => v.as_object().ok_or_else(invalid)?,
            None => &empty,
        };
        op.validate(args)?;
        let string = |key: &str| args.get(key).and_then(Value::as_str);
        let part = |key: &str| -> Result<String, (i64, String)> {
            let id = string(key).ok_or_else(invalid)?;
            if id.contains(RESERVED) {
                return Err(invalid());
            }
            Ok(segment(id))
        };
        let mut body = None;
        let mut thread = None;
        let path = match op.name {
            "list_agents" | "list_workflows" => format!("/api/{}?partial=true", op.group),
            "list_tools" => "/api/tools".to_owned(),
            "get_agent" => format!("/api/agents/{}", part("agentId")?),
            "get_workflow" => format!("/api/workflows/{}", part("workflowId")?),
            "get_tool" => format!("/api/tools/{}", part("toolId")?),
            "call_agent" => {
                let mut payload = json!({"messages":[{"role":"user","content":args["message"]}]});
                if string("resourceId").is_some_and(|id| id != "local") {
                    return Err(invalid());
                }
                let id = string("threadId")
                    .map(str::to_owned)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                payload["memory"] = json!({"thread":id,"resource":"local"});
                thread = Some(id);
                body = Some(payload);
                format!("/api/agents/{}/generate", part("agentId")?)
            }
            "start_workflow" => {
                let id = match string("runId") {
                    Some(_) => part("runId")?,
                    None => uuid::Uuid::new_v4().to_string(),
                };
                body = Some(start_body(args));
                let base = format!("/api/workflows/{}", part("workflowId")?);
                for (action, payload) in [("create-run", Some(json!({}))), ("start", body.take())] {
                    match self
                        .invoker
                        .invoke(format!("{base}/{action}?runId={id}"), payload)
                        .await?
                    {
                        Execution::Success(_) => (),
                        failure => return Ok(failure),
                    }
                }
                format!("{base}/runs/{id}")
            }
            "get_workflow_run" => {
                let mut path = format!(
                    "/api/workflows/{}/runs/{}",
                    part("workflowId")?,
                    part("runId")?
                );
                if let Some(fields) = string("fields") {
                    path.push_str("?fields=");
                    path.extend(url::form_urlencoded::byte_serialize(fields.as_bytes()));
                }
                path
            }
            "resume_workflow_run" => {
                let data: Map<_, _> = args
                    .iter()
                    .filter(|(key, _)| matches!(key.as_str(), "step" | "resumeData"))
                    .map(|(key, v)| (key.clone(), v.clone()))
                    .collect();
                body = Some(Value::Object(data));
                format!(
                    "/api/workflows/{}/resume?runId={}",
                    part("workflowId")?,
                    part("runId")?
                )
            }
            "cancel_workflow_run" => {
                body = Some(json!({}));
                format!(
                    "/api/workflows/{}/runs/{}/cancel",
                    part("workflowId")?,
                    part("runId")?
                )
            }
            "call_tool" => {
                body = Some(json!({"data":args.get("data").cloned().unwrap_or_else(||json!({}))}));
                format!("/api/tools/{}/execute", part("toolId")?)
            }
            _ => return Err(invalid()),
        };
        let mut value = match self.invoker.invoke(path, body).await? {
            Execution::Success(value) => value,
            failure => return Ok(failure),
        };
        if op.name.starts_with("list_") {
            let query = string("query").unwrap_or_default().to_lowercase();
            let items = value
                .as_object()
                .ok_or_else(|| (-32603, "Invalid catalogue".to_owned()))?
                .iter()
                .filter_map(|(key, item)| {
                    let id = item["id"].as_str().unwrap_or(key);
                    let name = item["name"].as_str().unwrap_or(id);
                    if !query.is_empty()
                        && !id.to_lowercase().contains(&query)
                        && !name.to_lowercase().contains(&query)
                    {
                        return None;
                    }
                    let mut listing = json!({"id":id,"name":name});
                    if let Some(description) = item.get("description") {
                        listing["description"] = description.clone();
                    }
                    Some(listing)
                })
                .collect::<Vec<_>>();
            value = json!({(op.group):items});
        }
        if let Some(thread) = thread {
            value = json!({"text":value["text"],"threadId":thread,"runId":value["runId"],"usage":value.get("totalUsage").or_else(||value.get("usage"))});
        }
        Ok(Execution::Success(value))
    }
}

#[derive(Clone)]
pub(super) struct Invoker {
    routes: Router,
    project: Option<McpProject>,
    principal: Option<ApiPrincipal>,
    scope: Option<ProjectScope>,
}

impl Invoker {
    pub(super) async fn invoke(
        &self,
        path: String,
        body: Option<Value>,
    ) -> Result<Execution, (i64, String)> {
        let mut request = axum::http::Request::builder()
            .method(if body.is_some() {
                Method::POST
            } else {
                Method::GET
            })
            .uri(path)
            .header(header::HOST, "localhost")
            .header("origin", "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json");
        if let Some(project) = &self.project {
            request = request.header("x-scarlett-project", &project.project_id);
        }
        let mut request = request
            .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
            .map_err(|_| invalid())?;
        if let Some(principal) = &self.principal {
            request.extensions_mut().insert(principal.clone());
        }
        if let Some(scope) = &self.scope {
            request.extensions_mut().insert(scope.clone());
        }
        let response = self
            .routes
            .clone()
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {});
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1_048_576)
            .await
            .map_err(|_| (-32603, TOO_LARGE.to_owned()))?;
        if !status.is_success() {
            return Ok(Execution::Failure(
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| (-32603, "Invalid tool result".to_owned()))?;
        Ok(Execution::Success(value))
    }
}
