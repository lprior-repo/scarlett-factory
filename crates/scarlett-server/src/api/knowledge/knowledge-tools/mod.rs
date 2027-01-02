use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use scarlett_runtime::knowledge::KnowledgeError;
use scarlett_runtime::knowledge_access::{
    CompiledScopes, KnowledgeRole, ParentAddress, page_key_problem, page_key_separator_problem,
    parse_page_ref,
};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;

use super::knowledge_binding;

mod definitions;
mod note;
mod page;
mod pin;
mod positions;
mod sequence;

pub(crate) use definitions::knowledge_tool_definitions;
use note::note_tool;
use page::page_tool;
use pin::pin_tool;
use sequence::sequence_tool;

pub(crate) const TOOL_NAMES: [&str; 4] = [
    "knowledge_page",
    "knowledge_note",
    "knowledge_sequence",
    "knowledge_pin",
];

#[derive(Debug)]
pub(crate) struct ToolError(pub String);

impl ToolError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for ToolError {}

impl From<KnowledgeError> for ToolError {
    fn from(error: KnowledgeError) -> Self {
        Self(error.0)
    }
}

impl From<sqlx::Error> for ToolError {
    fn from(error: sqlx::Error) -> Self {
        Self(format!("Knowledge write failed: {error}"))
    }
}

fn timestamp(value: chrono::DateTime<chrono::Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

type DbResult<T> = Result<T, ToolError>;

#[derive(Clone, Debug)]
pub(crate) struct Page {
    pub id: String,
    pub scope_id: String,
    pub parent_id: Option<String>,
    pub is_scope: bool,
    pub address: Option<String>,
    pub declaration: Option<String>,
    pub key: Option<String>,
    pub position: String,
    pub name: String,
    pub description: Option<String>,
    pub body: Option<String>,
    pub schema: Option<String>,
    pub page_type: Option<String>,
    pub properties: Option<Value>,
    pub version: i32,
    pub occurred_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl Page {
    fn from_row(row: &sqlx::postgres::PgRow) -> DbResult<Self> {
        let text = |name: &str| -> DbResult<Option<String>> {
            row.try_get(name).map_err(ToolError::from)
        };
        Ok(Self {
            id: text("id")?.unwrap_or_default(),
            scope_id: text("scope_id")?.unwrap_or_default(),
            parent_id: text("parent_id")?,
            is_scope: row.try_get("is_scope").map_err(ToolError::from)?,
            address: text("address")?,
            declaration: text("declaration")?,
            key: text("key")?,
            position: text("position")?.unwrap_or_else(|| "10".to_owned()),
            name: text("name")?.unwrap_or_default(),
            description: text("description")?,
            body: text("body")?,
            schema: text("schema")?,
            page_type: text("type")?,
            properties: row.try_get("properties").map_err(ToolError::from)?,
            version: row.try_get("version").map_err(ToolError::from)?,
            occurred_at: row.try_get("occurred_at").map_err(ToolError::from)?,
        })
    }

    fn summary(&self) -> Value {
        let mut value = json!({
            "id": self.id,
            "scopeId": self.scope_id,
            "parentId": self.parent_id,
            "isScope": self.is_scope,
            "address": self.address,
            "declaration": self.declaration,
            "key": self.key,
            "position": self.position,
            "name": self.name,
            "description": self.description,
            "version": self.version,
        });
        if let Some(body) = &self.body {
            value["body"] = json!(body);
        }
        if let Some(schema) = &self.schema {
            value["schema"] = json!(schema);
        }
        if let Some(page_type) = &self.page_type {
            value["type"] = json!(page_type);
        }
        if let Some(properties) = &self.properties {
            value["properties"] = properties.clone();
        }
        if let Some(occurred_at) = self.occurred_at {
            value["occurredAt"] = json!(timestamp(occurred_at));
        }
        value
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Note {
    pub id: String,
    pub page_id: String,
    pub text: String,
    pub when_at: Option<chrono::DateTime<chrono::Utc>>,
    pub stamps: Vec<String>,
    pub mentions: Vec<String>,
    pub provenance: Value,
    pub version: i32,
}

impl Note {
    fn from_row(row: &sqlx::postgres::PgRow) -> DbResult<Self> {
        Ok(Self {
            id: row.try_get("id").map_err(ToolError::from)?,
            page_id: row.try_get("page_id").map_err(ToolError::from)?,
            text: row.try_get("text").map_err(ToolError::from)?,
            when_at: row.try_get("when_at").map_err(ToolError::from)?,
            stamps: row.try_get("stamp_scope_ids").map_err(ToolError::from)?,
            mentions: row.try_get("mentions").map_err(ToolError::from)?,
            provenance: row.try_get("provenance").map_err(ToolError::from)?,
            version: row.try_get("version").map_err(ToolError::from)?,
        })
    }

    fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "pageId": self.page_id,
            "text": self.text,
            "when": self.when_at.map(timestamp),
            "stampScopeIds": self.stamps,
            "mentions": self.mentions,
            "version": self.version,
        })
    }
}

pub(crate) fn not_found(reference: &str) -> ToolError {
    ToolError::new(format!(
        "Knowledge page \"{reference}\" not found or not readable. Check the reference and your held scopes and access."
    ))
}

pub(crate) fn require_role(
    scopes: &CompiledScopes,
    principals: &[String],
    page: &Page,
    minimum: KnowledgeRole,
    action: &str,
) -> DbResult<()> {
    let parent_address = parent_address(scopes, page)?;
    let role = scopes.role_on(principals, &page.address.clone().unwrap_or(page.scope_id.clone()), parent_address);
    let Some(role) = role else {
        return Err(ToolError::new(format!(
            "{action} needs {} on \"{}\"; this run has no role there.",
            minimum.as_str(),
            page.address.clone().unwrap_or(page.scope_id.clone())
        )));
    };
    if !role.at_least(minimum) {
        return Err(ToolError::new(format!(
            "{action} needs {} on \"{}\"; this run has {role} there.",
            minimum.as_str(),
            page.address.clone().unwrap_or(page.scope_id.clone()),
            role = role.as_str()
        )));
    }
    Ok(())
}

pub(crate) fn parent_address<'a>(scopes: &CompiledScopes, page: &'a Page) -> DbResult<ParentAddress<'a>> {
    let Some(address) = page.address.as_deref() else {
        return Ok(ParentAddress::None);
    };
    if scopes.match_address(address).is_some_and(|matched| matched.declaration.is_empty()) {
        return Ok(ParentAddress::None);
    }
    if page.parent_id.is_none() {
        return Ok(ParentAddress::None);
    }
    Ok(ParentAddress::Address(address))
}

pub(crate) fn provenance(context: &KnowledgeExecutionContext) -> Value {
    let mut value = Map::new();
    if let Some(agent_id) = &context.agent_id {
        value.insert("agentId".to_owned(), json!(agent_id));
    }
    if let Some(resource_id) = &context.resource_id {
        value.insert("resourceId".to_owned(), json!(resource_id));
    }
    if let Some(thread_id) = &context.thread_id {
        value.insert("threadId".to_owned(), json!(thread_id));
    }
    value.insert(
        "runScopes".to_owned(),
        json!(context.run_scopes),
    );
    Value::Object(value)
}

pub(crate) async fn load_page(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    reference: &str,
) -> DbResult<Option<Page>> {
    if let Some((scope_address, path)) = parse_page_ref(reference) {
        let scope = sqlx::query(
            "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND is_scope=TRUE AND address=$4 AND deleted_at IS NULL AND merged_into IS NULL",
        )
        .bind(&context.org_id)
        .bind(context.project_id.to_string())
        .bind(&context.instance_key)
        .bind(&scope_address)
        .fetch_optional(&mut **transaction)
        .await?;
        let Some(scope) = scope else {
            return Ok(None);
        };
        let scope = Page::from_row(&scope)?;
        let mut current = scope;
        for segment in path {
            let row = sqlx::query(
                "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND key=$5 AND deleted_at IS NULL AND merged_into IS NULL",
            )
            .bind(&context.org_id)
            .bind(context.project_id.to_string())
            .bind(&context.instance_key)
            .bind(&current.id)
            .bind(&segment)
            .fetch_optional(&mut **transaction)
            .await?;
            let Some(row) = row else {
                return Ok(None);
            };
            current = Page::from_row(&row)?;
        }
        return Ok(Some(current));
    }
    let row = sqlx::query(
        "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND deleted_at IS NULL AND merged_into IS NULL",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(reference)
    .fetch_optional(&mut **transaction)
    .await?;
    row.as_ref().map(Page::from_row).transpose()
}

pub(crate) async fn load_scope_by_address(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    address: &str,
) -> DbResult<Option<Page>> {
    let row = sqlx::query(
        "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND is_scope=TRUE AND address=$4 AND deleted_at IS NULL AND merged_into IS NULL",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(address)
    .fetch_optional(&mut **transaction)
    .await?;
    row.as_ref().map(Page::from_row).transpose()
}

pub(crate) async fn scope_of(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    page: &Page,
) -> DbResult<Page> {
    if page.is_scope {
        return Ok(page.clone());
    }
    let row = sqlx::query(
        "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND deleted_at IS NULL AND merged_into IS NULL",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(&page.scope_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(row) = row else {
        return Err(not_found(&page.scope_id));
    };
    Page::from_row(&row)
}

pub(crate) use positions::next_position;
pub(crate) use positions::position_between;
pub(crate) async fn activity(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    action: &str,
    scope_id: &str,
    page_id: &str,
    note_id: Option<&str>,
    provenance: &Value,
) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO scarlett_knowledge_activity (org_id,project_id,instance_key,id,action,scope_id,page_id,note_id,provenance) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(Uuid::new_v4().to_string())
    .bind(action)
    .bind(scope_id)
    .bind(page_id)
    .bind(note_id)
    .bind(provenance)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub(crate) async fn change(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    kind: &str,
    op: &str,
    page_id: Option<&str>,
    scope_id: Option<&str>,
    from_scope_id: Option<&str>,
    note_id: Option<&str>,
    item_id: Option<&str>,
) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO scarlett_knowledge_changes (org_id,project_id,instance_key,kind,op,page_id,scope_id,from_scope_id,note_id,item_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(kind)
    .bind(op)
    .bind(page_id)
    .bind(scope_id)
    .bind(from_scope_id)
    .bind(note_id)
    .bind(item_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub(crate) fn expected_version(args: &Value, current: i32) -> DbResult<i32> {
    match args.get("expectedVersion") {
        None => Ok(current),
        Some(value) => {
            let expected = value
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .filter(|value| *value >= 1)
                .ok_or_else(|| ToolError::new("expectedVersion must be a positive integer."))?;
            if expected != current {
                return Err(ToolError::new(format!(
                    "Knowledge page version conflict: expected {expected}, found {current}. Read the page again and retry."
                )));
            }
            Ok(expected)
        }
    }
}

pub(crate) fn is_write_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

pub(crate) async fn execute(
    pool: &PgPool,
    context: &KnowledgeExecutionContext,
    name: &str,
    args: &Value,
) -> Result<Value, ToolError> {
    let scopes = knowledge_binding::evaluator(context)?;
    let principals = knowledge_binding::principals(context)?;
    let mut transaction = pool.begin().await?;
    let result = match name {
        "knowledge_page" => page_tool(&mut transaction, context, &scopes, &principals, args).await,
        "knowledge_note" => note_tool(&mut transaction, context, &scopes, &principals, args).await,
        "knowledge_sequence" => {
            sequence_tool(&mut transaction, context, &scopes, &principals, args).await
        }
        "knowledge_pin" => pin_tool(&mut transaction, context, &scopes, &principals, args).await,
        _ => Err(ToolError::new(format!("Unknown Knowledge tool \"{name}\"."))),
    };
    match result {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

pub(crate) fn string_arg<'a>(args: &'a Value, key: &str) -> DbResult<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(ToolError::new(format!("{key} must be a string."))),
    }
}

pub(crate) fn optional_text(args: &Value, key: &str) -> DbResult<Option<Option<String>>> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(value)) => Ok(Some(Some(value.clone()))),
        Some(_) => Err(ToolError::new(format!("{key} must be a string."))),
    }
}

pub(crate) async fn resolve_page(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    reference: &str,
    minimum: Option<KnowledgeRole>,
) -> DbResult<Page> {
    let Some(page) = load_page(transaction, context, reference).await? else {
        return Err(not_found(reference));
    };
    let home = scope_of(transaction, context, &page).await?;
    if let Some(minimum) = minimum {
        require_role(scopes, principals, &home, minimum, "Reading a page")?;
    }
    Ok(page)
}

pub(crate) async fn materialize_scope(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    address: &str,
    minimum: KnowledgeRole,
    action: &str,
) -> DbResult<Page> {
    if let Some(existing) = load_scope_by_address(transaction, context, address).await? {
        require_role(scopes, principals, &existing, minimum, action)?;
        return Ok(existing);
    }
    let Some(matched) = scopes.match_address(address) else {
        return Err(ToolError::new(format!(
            "Knowledge scope \"{address}\" does not match a declared scope type."
        )));
    };
    let declaration = scopes
        .declarations
        .get(&matched.declaration)
        .ok_or_else(|| ToolError::new(format!("Knowledge scope declaration \"{}\" is not declared.", matched.declaration)))?;
    let placeholder = Page {
        id: String::new(),
        scope_id: address.to_owned(),
        parent_id: None,
        is_scope: true,
        address: Some(address.to_owned()),
        declaration: Some(matched.declaration.clone()),
        key: None,
        position: "10".to_owned(),
        name: address.to_owned(),
        description: None,
        body: None,
        schema: None,
        page_type: None,
        properties: None,
        version: 1,
        occurred_at: None,
    };
    require_role(scopes, principals, &placeholder, minimum, action)?;
    let id = Uuid::new_v4().to_string();
    let provenance = provenance(context);
    sqlx::query(
        "INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,parent_id,is_scope,address,declaration,name,created_by,updated_by) VALUES ($1,$2,$3,$4,$4,NULL,TRUE,$5,$6,$5,$7,$7) ON CONFLICT (org_id,project_id,instance_key,id) DO NOTHING",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(&id)
    .bind(address)
    .bind(&matched.declaration)
    .bind(&provenance)
    .execute(&mut **transaction)
    .await?;
    activity(
        transaction,
        context,
        "scope-created",
        &id,
        &id,
        None,
        &provenance,
    )
    .await?;
    change(
        transaction,
        context,
        "scope",
        "create",
        Some(&id),
        Some(&id),
        None,
        None,
        None,
    )
    .await?;
    let _ = declaration;
    load_scope_by_address(transaction, context, address)
        .await?
        .ok_or_else(|| not_found(address))
}

