use std::collections::BTreeMap;

use axum::{body::{Body, to_bytes}, extract::Request, http::{Method, request::Parts}};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{StoredScope, browser, builder_name, registry, scarlett_task_tools};

const MAX_CONNECTIONS: usize = 16;
const MAX_TOOLS: usize = 512;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("Tool catalog storage unavailable")]
    Storage(#[from] sqlx::Error),
    #[error("Tool catalog capacity exceeded")]
    Capacity,
    #[error("Conflicting tool definitions")]
    Collision,
    #[error("MCP catalog unavailable")]
    Upstream,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Binding {
    client_id: String,
    server: String,
    tool: String,
}

#[derive(Clone)]
pub(super) struct Remote {
    binding: Binding,
    version: String,
}

pub(super) struct Tool {
    pub definition: Value,
    schema: Value,
    provider_schema: Option<Value>,
    pub remote: Option<Remote>,
    pub approval: bool,
}

impl Tool {
    pub fn target(&self) -> Value {
        json!([self.definition, self.schema, self.provider_schema,
            self.remote.as_ref().map(|r| (&r.binding, &r.version)), self.approval])
    }

    pub fn issues(&self, input: &Value) -> Vec<String> {
        use crate::units::json_schema::schema_issues;
        let issues = schema_issues(input, &self.schema, "data");
        match &self.provider_schema {
            Some(schema) if issues.is_empty() => schema_issues(input, schema, "data"),
            _ => issues,
        }
    }
}

pub(super) fn assignment<'a>(tools: &'a Value, id: &str) -> Option<&'a Value> {
    if let Some(entries) = tools.as_object() {
        return entries.iter().find(|(key, value)| {
            value["id"].as_str().map_or(key.as_str(), |id| id) == id
        }).map(|(_, value)| value);
    }
    tools.as_array()?.iter().find(|value| value.as_str() == Some(id))
}

pub(super) fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn schema(value: &Value) -> Option<Value> {
    let raw = match value.as_str() {
        Some(text) => serde_json::from_str(text).ok()?,
        None => value.clone(),
    };
    let schema = match raw.get("json") {
        Some(value) => value.clone(),
        None => raw,
    };
    (schema.is_object() || schema.is_boolean()).then_some(schema)
}

fn workspace_tool(id: &str) -> bool {
    cfg!(target_os = "linux") && matches!(id, "view" | "file_stat" | "find_files" | "search_content")
}

pub(super) fn is_workspace(id: &str) -> bool {
    workspace_tool(id)
}

fn built_in(id: &str, definition: &Value, parts: &Parts) -> Option<Tool> {
    let browser = browser::tool_name(id).is_some()
        && parts.extensions.get::<std::sync::Arc<browser::Runtime>>().is_some();
    let supported = workspace_tool(id) || browser || builder_name(id).is_some()
        || scarlett_task_tools::TaskTool::parse(id).is_some()
        || matches!(id, "query-vectors" | "retrieve-graph" | "notification-inbox" | "run-workflow"
            | "create-workflow" | "list-workflows" | "get-workflow" | "delete-workflow")
        || id == super::document_tool::ID || id == super::script_tool::ID;
    if !supported {
        return None;
    }
    let approval = definition["requireApproval"] == true || id == super::script_tool::ID
        || matches!(id, "browser_goto" | "browser_back" | "browser_close" | "notification-inbox"
            | "run-workflow" | "create-workflow" | "delete-workflow" | "save-workflow");
    let mut definition = definition.clone();
    definition["requireApproval"] = json!(approval);
    Some(Tool { schema: schema(&definition["inputSchema"])?, provider_schema: None, definition, remote: None, approval })
}

fn add(catalog: &mut BTreeMap<String, Tool>, key: String, tool: Tool) -> Result<(), Error> {
    if let Some(existing) = catalog.get(&key) {
        return if existing.target() == tool.target() { Ok(()) } else { Err(Error::Collision) };
    }
    if catalog.len() >= MAX_TOOLS {
        return Err(Error::Capacity);
    }
    catalog.insert(key, tool);
    Ok(())
}

pub(super) async fn load(
    pool: &PgPool, scope: &StoredScope, parts: &Parts, wanted: Option<&str>,
) -> Result<BTreeMap<String, Tool>, Error> {
    let mut tools = BTreeMap::new();
    if let Some(built_ins) = registry()["tools"].as_object() {
        for (key, definition) in built_ins {
            let Some(id) = definition["id"].as_str() else { continue };
            if wanted.is_none_or(|wanted| wanted == id || wanted == key)
                && let Some(tool) = built_in(id, definition, parts)
            {
                add(&mut tools, key.clone(), tool)?;
            }
        }
    }
    let custom = custom_entries(pool, scope, wanted).await?;
    if wanted.is_some() && custom.is_empty() && !tools.is_empty() {
        return Ok(tools);
    }
    let connections = connections(pool, scope).await?;
    let (tools, remote) = discover(tools, parts, connections, wanted, &custom).await?;
    add_custom(tools, remote, custom)
}

async fn custom_entries(
    pool: &PgPool, scope: &StoredScope, wanted: Option<&str>,
) -> Result<Vec<(String, Value)>, Error> {
    let entries = sqlx::query_as::<_, (String, Value)>(r#"SELECT COALESCE(entry.value->>'id', entry.key), entry.value
        FROM scarlett_agents a
        JOIN scarlett_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
            AND v.org_id=a.org_id AND v.project_id=a.project_id
        CROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(v.tools)='object' THEN v.tools ELSE '{}'::jsonb END) entry
        WHERE a.org_id=$1 AND a.project_id=$2 AND a.status='published'
            AND (a."authorId" IS NULL OR a."authorId"=$3 OR a.visibility='public')
            AND jsonb_typeof(entry.value->'implementation')='object'
            AND ($4::text IS NULL OR COALESCE(entry.value->>'id',entry.key)=$4)
        ORDER BY a.id,entry.key LIMIT 513"#)
        .bind(scope.org_id()).bind(scope.project_id()).bind(scope.user_id()).bind(wanted)
        .fetch_all(pool).await?;
    if entries.len() > MAX_TOOLS { return Err(Error::Capacity); }
    Ok(entries)
}

async fn connections(pool: &PgPool, scope: &StoredScope) -> Result<Vec<(String, String, String)>, Error> {
    let rows = sqlx::query_as::<_, (String, String, String)>(r#"SELECT c.id, v.id, server.key
        FROM scarlett_mcp_clients c
        JOIN scarlett_mcp_client_versions v ON v.id=c."activeVersionId" AND v."mcpClientId"=c.id
        CROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(v.servers)='object' THEN v.servers ELSE '{}'::jsonb END) server
        WHERE c."organizationId"=$1 AND c."projectId"=$2 AND c.status='published'
            AND (c."authorId" IS NULL OR c."authorId"=$3)
            AND server.value->>'type'='http'
        ORDER BY c.id,server.key LIMIT 17"#)
        .bind(scope.org_id()).bind(scope.project_key()).bind(scope.user_id()).fetch_all(pool).await?;
    if rows.len() > MAX_CONNECTIONS { return Err(Error::Capacity); }
    Ok(rows)
}

fn component(value: &str) -> String {
    use std::fmt::Write;
    let mut escaped = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            let _ = write!(&mut escaped, "%{byte:02X}");
        }
    }
    escaped
}

fn remote_id(binding: &Binding) -> String {
    let identity = json!([binding.client_id, binding.server]);
    let key = blake3::hash(identity.to_string().as_bytes());
    format!("mcp-{key}-{}", binding.tool)
}

fn internal(parts: &Parts, method: Method, path: String, body: Body) -> Result<Request, Error> {
    let mut call = Request::builder().method(method).uri(path).body(body).map_err(|_| Error::Upstream)?;
    call.extensions_mut().clone_from(&parts.extensions);
    call.headers_mut().clone_from(&parts.headers);
    call.headers_mut().remove(axum::http::header::CONTENT_LENGTH);
    Ok(call)
}

async fn list_remote(parts: &Parts, client_id: &str, server: &str, version: &str) -> Result<Vec<Value>, Error> {
    let path = format!("/api/mcp/{}/tools?server={}&version={}", component(client_id), component(server), component(version));
    let response = crate::units::mcp::handle(internal(parts, Method::GET, path, Body::empty())?).await;
    if !response.status().is_success() {
        return Err(Error::Upstream);
    }
    #[derive(Deserialize)]
    struct Listing { tools: Vec<Value> }
    let body = to_bytes(response.into_body(), MAX_RESPONSE).await.map_err(|_| Error::Upstream)?;
    let listing: Listing = serde_json::from_slice(&body).map_err(|_| Error::Upstream)?;
    if listing.tools.len() > MAX_TOOLS { return Err(Error::Capacity); }
    Ok(listing.tools)
}

fn remote_tool(values: Value, mut binding: Binding, version: &str) -> Option<(String, Tool)> {
    let name = values["name"].as_str().filter(|name| valid_id(name))?;
    let input = schema(&values["inputSchema"])?;
    binding.tool = name.to_owned();
    let id = remote_id(&binding);
    let definition = json!({"id":id,"source":"mcp","name":name,"description":values["description"].as_str(),
        "clientId":binding.client_id,"server":binding.server,"inputSchema":input,"requireApproval":true});
    let remote = Remote { binding, version: version.to_owned() };
    Some((id, Tool { definition, schema: input, provider_schema: None, remote: Some(remote), approval: true }))
}

async fn discover(
    mut tools: BTreeMap<String, Tool>, parts: &Parts, connections: Vec<(String, String, String)>,
    wanted: Option<&str>, custom: &[(String, Value)],
) -> Result<(BTreeMap<String, Tool>, BTreeMap<String, Tool>), Error> {
    let mut aliases = BTreeMap::new();
    for (client_id, version, server) in connections {
        let base = Binding { client_id, server, tool: String::new() };
        let prefix = remote_id(&base);
        let referenced = custom.iter().any(|(_, value)| {
            let binding = &value["implementation"];
            binding["clientId"] == base.client_id && binding["server"] == base.server
        });
        if !referenced && wanted.is_some_and(|id| !id.starts_with(&prefix)) {
            continue;
        }
        let remote = list_remote(parts, &base.client_id, &base.server, &version).await?;
        for value in remote {
            let Some((id, tool)) = remote_tool(value, base.clone(), &version) else { continue };
            if wanted.is_none_or(|wanted| wanted == id) {
                add(&mut tools, id, tool)?;
            } else if referenced {
                add(&mut aliases, id, tool)?;
            }
        }
    }
    Ok((tools, aliases))
}

pub(super) fn binding(value: &Value) -> Option<Binding> {
    let mut fields = value.as_object()?.clone();
    if fields.remove("type")?.as_str()? != "mcp" { return None; }
    let binding: Binding = serde_json::from_value(Value::Object(fields)).ok()?;
    let valid = [&binding.client_id, &binding.server, &binding.tool]
        .into_iter()
        .all(|part| valid_id(part));
    valid.then_some(binding)
}

fn add_custom(
    mut tools: BTreeMap<String, Tool>, aliases: BTreeMap<String, Tool>, custom: Vec<(String, Value)>,
) -> Result<BTreeMap<String, Tool>, Error> {
    for (id, value) in custom {
        let Some(binding) = binding(&value["implementation"]) else { continue };
        let key = remote_id(&binding);
        let Some(remote) = tools.get(&key).or_else(|| aliases.get(&key)) else { continue };
        let Some(input) = schema(&value["inputSchema"]) else { continue };
        let definition = json!({"id":id,"source":"stored","description":value["description"].as_str(),
            "inputSchema":input,"requireApproval":true});
        let tool = Tool { definition, schema: input, provider_schema: Some(remote.schema.clone()),
            remote: remote.remote.clone(), approval: true };
        add(&mut tools, id, tool)?;
    }
    Ok(tools)
}

pub(super) fn same_binding(value: &Value, remote: &Remote) -> bool {
    binding(value).is_some_and(|binding| remote_id(&binding) == remote_id(&remote.binding))
}

impl Remote {
    pub fn is_assigned(&self, clients: &Value) -> bool {
        assignment(clients, &self.binding.client_id).is_some()
    }

    pub async fn execute(&self, request: Request, input: &Value, approval: uuid::Uuid) -> Result<axum::response::Response, Error> {
        let binding = &self.binding;
        let path = format!("/api/mcp/{}/tools/{}/execute?server={}&version={}", component(&binding.client_id),
            component(&binding.tool), component(&binding.server), component(&self.version));
        let payload = json!({"data":input}).to_string();
        let (parts, _) = request.into_parts();
        let mut request = internal(&parts, Method::POST, path, Body::from(payload))?;
        request.extensions_mut().insert(crate::units::builtin_mcp::remote::ApprovedCall::new(approval));
        Ok(crate::units::mcp::handle(request).await)
    }
}
