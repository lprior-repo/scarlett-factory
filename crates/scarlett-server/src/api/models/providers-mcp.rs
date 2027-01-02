use super::{Body, Method, Request, StatusCode, Value, json};
use super::adapter::{self, Adapter, Context, Failure, Operation, Result};
use super::query::ConnectionQuery;
use crate::units::builtin_mcp::remote;
use serde_json::Map;

pub(super) struct Mcp;

const MAX_SERVERS: usize = 16;
const MAX_TOOLS: usize = 400;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(sqlx::FromRow)]
struct Server {
    client: String,
    name: String,
}

impl Server {
    fn slug(&self) -> String {
        format!("{}~{}", component(&self.client), component(&self.name))
    }

    async fn tools(&self, context: &Context<'_>) -> Result<Vec<Value>> {
        let query = server_query(&self.name);
        let path = format!("/api/mcp/{}/tools?{query}", component(&self.client));
        let mut request = Request::builder().method(Method::GET).uri(path).body(Body::empty()).map_err(|_| Failure::Storage)?;
        *request.headers_mut() = context.headers.clone();
        *request.extensions_mut() = context.extensions.clone();
        let response = remote::handle(request).await;
        match response.status() {
            StatusCode::OK => {},
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => return Err(Failure::Missing),
            StatusCode::INTERNAL_SERVER_ERROR => return Err(Failure::Storage),
            _ => return Err(Failure::Upstream),
        }
        let bytes = axum::body::to_bytes(response.into_body(), MAX_RESPONSE).await.map_err(|_| Failure::Upstream)?;
        let mut body: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Upstream)?;
        let Some(Value::Array(tools)) = body.get_mut("tools").map(Value::take) else {
            return Err(Failure::Upstream);
        };
        if tools.len() > MAX_TOOLS {
            return Err(Failure::Upstream);
        }
        Ok(tools)
    }
}

fn server_query(server: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("server", server);
    query.finish()
}

fn component(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>().replace('+', "%20").replace('~', "%7E")
}

async fn inventory(context: &Context<'_>) -> Result<Vec<Server>> {
    let project = context.auth.project_id.ok_or(Failure::Missing)?.to_string();
    let rows = sqlx::query_as::<_, Server>(r#"SELECT p.id AS client, server.key AS name
        FROM scarlett_mcp_clients p JOIN scarlett_mcp_client_versions v
          ON v.id = p."activeVersionId" AND v."mcpClientId" = p.id
        CROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(v.servers) = 'object' THEN v.servers ELSE '{}'::jsonb END) server
        WHERE p."organizationId" = $1 AND p."projectId" = $2 AND p.status = 'published'
          AND (p."authorId" IS NULL OR p."authorId" = $3)
          AND server.value ->> 'type' = 'http' ORDER BY p.id, server.key LIMIT $4"#)
        .bind(&context.auth.org_id).bind(project).bind(&context.auth.user_id)
        .bind((MAX_SERVERS + 1) as i64).fetch_all(context.pool).await?;
    if rows.len() > MAX_SERVERS {
        return Err(Failure::Invalid("Too many configured MCP servers"));
    }
    Ok(rows)
}

async fn server(context: &Context<'_>, toolkit: &str) -> Result<Server> {
    inventory(context).await?.into_iter().find(|entry| entry.slug() == toolkit).ok_or(Failure::Missing)
}

#[async_trait::async_trait]
impl Adapter for Mcp {
    async fn request(&self, context: Context<'_>, operation: Operation<'_>) -> Result<Value> {
        match operation {
            Operation::Toolkits => kits(&context).await,
            Operation::Tools(toolkit) => tools(&context, toolkit).await,
            Operation::Schema(slug) => schema(&context, slug).await,
            Operation::Health => adapter::health(probe(&context).await),
            Operation::Fields(toolkit) => {
                server(&context, toolkit).await?.tools(&context).await?;
                Ok(json!({"fields":[]}))
            }
            Operation::Connections(query) => connections(&context, query).await,
            Operation::Authorize(body) => authorize(&context, body).await,
            Operation::AuthStatus(id) => poll(&context, id).await,
            Operation::Status(ids, toolkits) => statuses(&context, ids, toolkits).await,
        }
    }

    async fn revoke(&self, _: &str) -> Result<bool> {
        Ok(false)
    }

    fn supports_revoke(&self) -> bool { false }
}

async fn probe(context: &Context<'_>) -> Result<()> {
    let servers = inventory(context).await?;
    if servers.is_empty() { return Err(Failure::Upstream); }
    for server in servers { server.tools(context).await?; }
    Ok(())
}

async fn kits(context: &Context<'_>) -> Result<Value> {
    let mut kits = Vec::new();
    for server in inventory(context).await? {
        server.tools(context).await?;
        kits.push(json!({"slug":server.slug(),"name":server.name}));
    }
    Ok(json!({"data":kits}))
}

async fn tools(context: &Context<'_>, toolkit: Option<&str>) -> Result<Value> {
    let mut entries = Vec::new();
    for server in inventory(context).await? {
        let kit = server.slug();
        if toolkit.is_some_and(|value| value != kit) { continue; }
        let tools = server.tools(context).await?;
        if entries.len().saturating_add(tools.len()) > MAX_TOOLS {
            return Err(Failure::Upstream);
        }
        for tool in tools {
            let name = tool["name"].as_str().ok_or(Failure::Upstream)?;
            let mut item = json!({"slug":format!("{kit}~{}", component(name)),"name":name,"toolkit":kit});
            if let Some(description) = tool["description"].as_str() { item["description"] = json!(description); }
            entries.push(item);
        }
    }
    Ok(json!({"data":entries}))
}

async fn schema(context: &Context<'_>, slug: &str) -> Result<Value> {
    let (toolkit, name) = slug.rsplit_once('~').ok_or(Failure::Missing)?;
    let mut tool = server(context, toolkit).await?.tools(context).await?.into_iter()
        .find(|tool| tool["name"].as_str().is_some_and(|value| component(value) == name)).ok_or(Failure::Missing)?;
    tool.get_mut("inputSchema").filter(|value| value.is_object()).map(Value::take).ok_or(Failure::Upstream)
}

#[derive(sqlx::FromRow)]
struct Connection {
    id: String,
    toolkit: String,
    label: Option<String>,
}

const CONNECTIONS: &str = r#"SELECT "connectionId" AS id, toolkit, label FROM public.scarlett_tool_provider_connections
    WHERE "providerId" = 'mcp' AND "authorId" = $1 AND org_id = $2 AND project_id = $3 AND NOT revoking AND scope = 'per-author'"#;

async fn authorize(context: &Context<'_>, body: &Value) -> Result<Value> {
    if body["scope"].as_str().is_some_and(|scope| scope != "per-author") || body["config"].as_object().is_some_and(|map| !map.is_empty()) {
        return Err(Failure::Invalid("MCP uses the stored server configuration and per-author connections"));
    }
    let toolkit = body["toolkit"].as_str().ok_or(Failure::Invalid("Toolkit required"))?;
    let existing = body["connectionId"].as_str().filter(|id| !id.is_empty());
    if let Some(id) = existing {
        if connection(context, id).await?.toolkit != toolkit { return Err(Failure::Missing); }
    }
    let endpoint = server(context, toolkit).await?;
    endpoint.tools(context).await?;
    let id = existing.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    let label = body["label"].as_str().map(str::trim).filter(|label| !label.is_empty());
    persist(context, &id, toolkit, label, existing.is_some()).await?;
    let query = server_query(&endpoint.name);
    Ok(json!({"authId":id,"url":format!("/api/mcp/{}/tools?{query}",component(&endpoint.client))}))
}

async fn persist(context: &Context<'_>, id: &str, toolkit: &str, label: Option<&str>, existing: bool) -> Result<()> {
    let query = if existing {
        r#"UPDATE public.scarlett_tool_provider_connections SET label=$5, "updatedAt"=now(), "updatedAtZ"=now()
            WHERE "providerId"='mcp' AND "authorId"=$1 AND org_id=$2 AND project_id=$3
            AND "connectionId"=$4 AND toolkit=$6 AND scope='per-author' AND NOT revoking"#
    } else {
        r#"INSERT INTO public.scarlett_tool_provider_connections
            ("authorId",org_id,project_id,"connectionId",label,toolkit,"providerId",scope,"createdAt","updatedAt")
            VALUES ($1,$2,$3,$4,$5,$6,'mcp','per-author',now(),now())"#
    };
    let result = sqlx::query(query).bind(&context.auth.user_id).bind(&context.auth.org_id)
        .bind(context.auth.project_id).bind(id).bind(label).bind(toolkit).execute(context.pool).await?;
    if result.rows_affected() != 1 { return Err(Failure::Missing); }
    Ok(())
}

async fn connection(context: &Context<'_>, id: &str) -> Result<Connection> {
    sqlx::query_as::<_, Connection>(&format!(r#"{CONNECTIONS} AND "connectionId" = $4"#))
        .bind(&context.auth.user_id).bind(&context.auth.org_id).bind(context.auth.project_id)
        .bind(id).fetch_optional(context.pool).await?.ok_or(Failure::Missing)
}

async fn poll(context: &Context<'_>, id: &str) -> Result<Value> {
    let record = connection(context, id).await?;
    let endpoint = server(context, &record.toolkit).await?;
    let status = if endpoint.tools(context).await.is_ok() { "completed" } else { "failed" };
    Ok(json!({"status":status}))
}

async fn connections(context: &Context<'_>, query: ConnectionQuery) -> Result<Value> {
    let endpoint = server(context, &query.toolkit).await?;
    let offset = (query.page - 1).checked_mul(query.per_page).ok_or(Failure::Invalid("Page is too large"))?;
    let rows = sqlx::query_as::<_, Connection>(&format!(r#"{CONNECTIONS} AND toolkit = $4
        AND ($5::text IS NULL OR scope = $5) ORDER BY "createdAt" DESC, "connectionId" LIMIT $6 OFFSET $7"#))
        .bind(&context.auth.user_id).bind(&context.auth.org_id).bind(context.auth.project_id)
        .bind(&query.toolkit).bind(query.scope).bind(query.per_page + 1).bind(offset).fetch_all(context.pool).await?;
    let take = usize::try_from(query.per_page).map_err(|_| Failure::Invalid("Invalid page size"))?;
    let has_more = rows.len() > take;
    let state = if !rows.is_empty() && endpoint.tools(context).await.is_ok() { "active" } else { "inactive" };
    let items = rows.into_iter().take(take).map(|row| json!({"connectionId":row.id,
        "label":row.label,"status":state,"scope":"per-author","authorId":context.auth.user_id})).collect::<Vec<_>>();
    Ok(json!({"items":items,"pagination":{"page":query.page,"perPage":query.per_page,"hasMore":has_more}}))
}

async fn statuses(context: &Context<'_>, ids: &[&str], toolkits: &[&str]) -> Result<Value> {
    let rows = sqlx::query_as::<_, Connection>(&format!(r#"{CONNECTIONS} AND ("connectionId", toolkit) IN
        (SELECT * FROM unnest($4::text[], $5::text[]))"#))
        .bind(&context.auth.user_id).bind(&context.auth.org_id).bind(context.auth.project_id)
        .bind(ids).bind(toolkits).fetch_all(context.pool).await?;
    let mut items = ids.iter().map(|id| ((*id).to_owned(), json!({"connected":false}))).collect::<Map<_, _>>();
    if rows.is_empty() { return Ok(json!({"items":items})); }
    for server in inventory(context).await? {
        let toolkit = server.slug();
        let Some(first) = rows.iter().position(|row| row.toolkit == toolkit) else { continue; };
        if server.tools(context).await.is_err() { continue; }
        for row in rows.iter().skip(first).filter(|row| row.toolkit == toolkit) {
            items.insert(row.id.clone(), json!({"connected":true}));
        }
    }
    Ok(json!({"items":items}))
}
