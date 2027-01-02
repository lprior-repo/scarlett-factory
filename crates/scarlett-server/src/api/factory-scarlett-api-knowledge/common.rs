use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::Timestamp;
use scarlett_runtime::knowledge::valid_offset_cursor;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, postgres::PgRow};
use std::collections::HashMap;
use url::form_urlencoded;

pub(super) struct Tenant {
    pub(super) org: String,
    pub(super) project: String,
    pub(super) key: String,
}

pub(super) type DbResult<T> = Result<T, Response>;
pub(super) type Params = HashMap<String, Vec<String>>;

const MAX_KNOWLEDGE_SCAN: usize = 5_000;

#[derive(Clone, Copy)]
pub(super) struct DbTimestamp(pub(super) Timestamp);

impl sqlx::Type<sqlx::Postgres> for DbTimestamp {
    pub(super) fn type_info() -> sqlx::postgres::PgTypeInfo {
        sqlx::postgres::PgTypeInfo::TIMESTAMPTZ
    }

    pub(super) fn compatible(ty: &sqlx::postgres::PgTypeInfo) -> bool {
        *ty == sqlx::postgres::PgTypeInfo::TIMESTAMPTZ
    }
}

impl<'q> sqlx::Encode<'q, sqlx::Postgres> for DbTimestamp {
    fn encode_by_ref(
        &self,
        buffer: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        let micros = self
            .0
            .as_microsecond()
            .checked_sub(946_684_800_000_000)
            .ok_or("Knowledge timestamp is out of range")?;
        <i64 as sqlx::Encode<'q, sqlx::Postgres>>::encode(micros, buffer)
    }

    fn size_hint(&self) -> usize {
        std::mem::size_of::<i64>()
    }
}

impl<'r> sqlx::Decode<'r, sqlx::Postgres> for DbTimestamp {
    pub(super) fn decode(
        value: sqlx::postgres::PgValueRef<'r>,
    ) -> Result<Self, sqlx::error::BoxDynError> {
        match value.format() {
            sqlx::postgres::PgValueFormat::Binary => {
                let micros = <i64 as sqlx::Decode<'r, sqlx::Postgres>>::decode(value)?;
                let unix_micros = micros
                    .checked_add(946_684_800_000_000)
                    .ok_or("Knowledge timestamp is out of range")?;
                Ok(DbTimestamp(Timestamp::from_microsecond(unix_micros)?))
            }
            sqlx::postgres::PgValueFormat::Text => {
                let text = value.as_str()?;
                let mut normalized = text.replacen(' ', "T", 1);
                if let Some(prefix) = normalized.strip_suffix("+00:00") {
                    normalized = format!("{prefix}Z");
                } else if let Some(prefix) = normalized.strip_suffix("+00") {
                    normalized = format!("{prefix}Z");
                }
                Ok(DbTimestamp(normalized.parse::<Timestamp>()?))
            }
        }
    }
}

pub(super) fn date(value: Timestamp) -> String {
    format!("{value:.3}")
}

pub(super) fn json_response(status: StatusCode, value: Value) -> Response {
    (status, axum::Json(value)).into_response()
}

pub(super) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    json_response(status, json!({"error": message.into()}))
}

pub(super) fn bad_query(field: &str, message: &str) -> Response {
    json_response(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
    )
}

pub(super) fn internal(context: &str, cause: sqlx::Error) -> Response {
    tracing::warn!(%cause, "Knowledge request failed: {context}");
    error(StatusCode::INTERNAL_SERVER_ERROR, context)
}

pub(super) fn decode_error(context: &str, cause: sqlx::Error) -> Response {
    internal(context, cause)
}

pub(super) fn query_params(uri: &axum::http::Uri) -> Params {
    let mut map = Params::new();
    for (key, value) in form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        map.entry(key.into_owned())
            .or_default()
            .push(value.into_owned());
    }
    map
}

pub(super) fn first<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(|values| values.first())
        .map(String::as_str)
}

pub(super) fn identifiers(
    params: &Params,
    key: &str,
    maximum: usize,
) -> Result<Vec<String>, Response> {
    let values = params.get(key).cloned().unwrap_or_default();
    if values.is_empty()
        || values.len() > maximum
        || values
            .iter()
            .any(|value| value.is_empty() || value.chars().count() > 512)
    {
        return Err(bad_query(
            key,
            &format!("Expected 1 to {maximum} non-empty identifiers of at most 512 characters"),
        ));
    }
    Ok(values)
}

pub(super) fn limit(params: &Params, key: &str, default: usize) -> Result<usize, Response> {
    let Some(raw) = first(params, key) else {
        return Ok(default);
    };
    raw.parse::<usize>()
        .ok()
        .filter(|value| (1..=100).contains(value))
        .ok_or_else(|| bad_query(key, "Expected an integer from 1 to 100"))
}

pub(super) fn sql_index(value: usize) -> DbResult<i64> {
    i64::try_from(value).map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Knowledge pagination is out of range",
        )
    })
}
pub(super) fn id_param<'a>(params: &'a Params, key: &str) -> Result<Option<&'a str>, Response> {
    let value = first(params, key);
    if value.is_some_and(|value| value.is_empty() || value.chars().count() > 512) {
        return Err(bad_query(
            key,
            "Expected an identifier of at most 512 characters",
        ));
    }
    Ok(value)
}

pub(super) fn timestamp_param(params: &Params, key: &str) -> Result<Option<Timestamp>, Response> {
    first(params, key)
        .map(|value| {
            value
                .parse::<Timestamp>()
                .map_err(|_| bad_query(key, "Invalid ISO date-time"))
        })
        .transpose()
}

pub(super) fn offset_cursor(params: &Params, key: &str) -> Result<usize, Response> {
    match first(params, key).filter(|value| !value.is_empty()) {
        Some(value) => {
            valid_offset_cursor(value).map_err(|cause| error(StatusCode::BAD_REQUEST, cause.0))
        }
        None => Ok(0),
    }
}

pub(super) fn string(row: &PgRow, name: &str) -> DbResult<String> {
    row.try_get(name)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn optional_string(row: &PgRow, name: &str) -> DbResult<Option<String>> {
    row.try_get(name)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn optional_date(row: &PgRow, name: &str) -> DbResult<Option<Timestamp>> {
    row.try_get::<Option<DbTimestamp>, _>(name)
        .map(|value| value.map(|value| value.0))
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn json_column(row: &PgRow, name: &str) -> DbResult<Value> {
    row.try_get(name)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn optional_json(row: &PgRow, name: &str) -> DbResult<Option<Value>> {
    row.try_get(name)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn strings(row: &PgRow, name: &str) -> DbResult<Vec<String>> {
    row.try_get(name)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn optional_strings(row: &PgRow, name: &str) -> DbResult<Option<Vec<String>>> {
    row.try_get(name)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn required_date(row: &PgRow, name: &str) -> DbResult<Timestamp> {
    row.try_get::<DbTimestamp, _>(name)
        .map(|value| value.0)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

pub(super) fn insert_optional(object: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), value);
    }
}

pub(super) fn optional_text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

pub(super) fn optional_iso(value: Option<Timestamp>) -> Value {
    value.map_or(Value::Null, |value| Value::String(date(value)))
}

pub(super) fn page_json(row: &PgRow) -> DbResult<Value> {
    let mut page = Map::new();
    page.insert("id".into(), json!(string(row, "id")?));
    page.insert("scopeId".into(), json!(string(row, "scope_id")?));
    page.insert(
        "parentId".into(),
        optional_text(optional_string(row, "parent_id")?),
    );
    page.insert(
        "isScope".into(),
        json!(
            row.try_get::<bool, _>("is_scope")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        ),
    );
    for (column, field) in [
        ("address", "address"),
        ("declaration", "declaration"),
        ("key", "key"),
        ("description", "description"),
        ("body", "body"),
        ("schema", "schema"),
        ("type", "type"),
    ] {
        insert_optional(
            &mut page,
            field,
            optional_string(row, column)?.map(Value::String),
        );
    }
    page.insert("position".into(), json!(string(row, "position")?));
    page.insert("name".into(), json!(string(row, "name")?));
    insert_optional(&mut page, "properties", optional_json(row, "properties")?);
    insert_optional(
        &mut page,
        "requireStrictPages",
        row.try_get::<Option<bool>, _>("require_strict_pages")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
            .map(Value::Bool),
    );
    page.insert(
        "version".into(),
        json!(
            row.try_get::<i32, _>("version")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        ),
    );
    page.insert("createdBy".into(), json_column(row, "created_by")?);
    page.insert("updatedBy".into(), json_column(row, "updated_by")?);
    page.insert(
        "createdAt".into(),
        json!(date(required_date(row, "created_at")?)),
    );
    page.insert(
        "updatedAt".into(),
        json!(date(required_date(row, "updated_at")?)),
    );
    insert_optional(
        &mut page,
        "occurredAt",
        optional_date(row, "occurred_at")?.map(|value| Value::String(date(value))),
    );
    insert_optional(
        &mut page,
        "deletedAt",
        optional_date(row, "deleted_at")?.map(|value| Value::String(date(value))),
    );
    insert_optional(
        &mut page,
        "deletedBy",
        optional_string(row, "deleted_by")?.map(Value::String),
    );
    insert_optional(
        &mut page,
        "mergedInto",
        optional_string(row, "merged_into")?.map(Value::String),
    );
    Ok(Value::Object(page))
}

pub(super) fn note_json(row: &PgRow) -> DbResult<Value> {
    let mut note = Map::new();
    note.insert("id".into(), json!(string(row, "id")?));
    note.insert("pageId".into(), json!(string(row, "page_id")?));
    note.insert("text".into(), json!(string(row, "text")?));
    insert_optional(
        &mut note,
        "when",
        optional_date(row, "when_at")?.map(|value| Value::String(date(value))),
    );
    note.insert(
        "stampScopeIds".into(),
        json!(strings(row, "stamp_scope_ids")?),
    );
    note.insert("mentions".into(), json!(strings(row, "mentions")?));
    note.insert("provenance".into(), json_column(row, "provenance")?);
    note.insert(
        "version".into(),
        json!(
            row.try_get::<i32, _>("version")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        ),
    );
    note.insert(
        "createdAt".into(),
        json!(date(required_date(row, "created_at")?)),
    );
    note.insert(
        "updatedAt".into(),
        json!(date(required_date(row, "updated_at")?)),
    );
    insert_optional(
        &mut note,
        "deletedAt",
        optional_date(row, "deleted_at")?.map(|value| Value::String(date(value))),
    );
    insert_optional(
        &mut note,
        "deletedBy",
        optional_string(row, "deleted_by")?.map(Value::String),
    );
    Ok(Value::Object(note))
}

pub(super) fn pin_json(row: &PgRow) -> DbResult<Value> {
    let mut pin = Map::new();
    pin.insert("id".into(), json!(string(row, "id")?));
    pin.insert("pageId".into(), json!(string(row, "page_id")?));
    pin.insert("kind".into(), json!(string(row, "kind")?));
    insert_optional(
        &mut pin,
        "depth",
        row.try_get::<Option<i32>, _>("depth")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
            .map(|value| json!(value)),
    );
    pin.insert("audience".into(), json!(strings(row, "audience")?));
    pin.insert("createdBy".into(), json!(string(row, "created_by")?));
    pin.insert(
        "createdAt".into(),
        json!(date(required_date(row, "created_at")?)),
    );
    pin.insert(
        "updatedAt".into(),
        json!(date(required_date(row, "updated_at")?)),
    );
    Ok(Value::Object(pin))
}

pub(super) fn sequence_json(row: &PgRow) -> DbResult<Value> {
    let schema = match optional_json(row, "item_schema")? {
        Some(Value::String(value)) => Value::String(value),
        _ => Value::Null,
    };
    Ok(json!({"orderBy":string(row,"order_by")?,"itemSchema":schema}))
}

pub(super) fn item_json(row: &PgRow) -> DbResult<Value> {
    let deleted = optional_date(row, "deleted_at")?.is_some();
    let placement = if deleted {
        Value::Null
    } else {
        match optional_json(row, "placement_identity")? {
            Some(Value::String(value)) => Value::String(value),
            _ => Value::Null,
        }
    };
    let title = if deleted {
        Value::Null
    } else {
        optional_text(optional_string(row, "title")?)
    };
    let body = if deleted {
        Value::Null
    } else {
        optional_text(optional_string(row, "body")?)
    };
    let links = if deleted {
        Value::Array(Vec::new())
    } else {
        json_column(row, "links")?
    };
    let properties = if deleted {
        Value::Null
    } else {
        optional_json(row, "properties")?.unwrap_or(Value::Null)
    };
    Ok(json!({
        "id":string(row,"id")?,"sequenceId":string(row,"sequence_id")?,
        "externalId":string(row,"external_id")?,"occurredAt":optional_iso(optional_date(row,"occurred_at")?),
        "position":optional_text(optional_string(row,"position")?),"writtenAt":date(required_date(row,"written_at")?),
        "editedAt":optional_iso(optional_date(row,"edited_at")?),"deletedAt":optional_iso(optional_date(row,"deleted_at")?),
        "type":optional_text(optional_string(row,"type")?),"title":title,
        "body":body,"links":links,
        "properties":properties,
        "version":row.try_get::<i32,_>("version").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?,
        "writtenBy":string(row,"written_by")?,"pageId":optional_text(optional_string(row,"page_id")?),
        "placementIdentity":placement,"stampScopeIds":optional_strings(row,"stamp_scope_ids")?
    }))
}

#[derive(Clone)]
pub(super) struct Page {
    pub(super) id: String,
    pub(super) scope_id: String,
    pub(super) parent_id: Option<String>,
    pub(super) is_scope: bool,
    pub(super) address: Option<String>,
    pub(super) declaration: Option<String>,
    pub(super) key: Option<String>,
    pub(super) position: String,
    pub(super) name: String,
    pub(super) updated_at: Timestamp,
    pub(super) json: Value,
}

pub(super) fn page(row: &PgRow) -> DbResult<Page> {
    Ok(Page {
        id: string(row, "id")?,
        scope_id: string(row, "scope_id")?,
        parent_id: optional_string(row, "parent_id")?,
        is_scope: row
            .try_get("is_scope")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?,
        address: optional_string(row, "address")?,
        declaration: optional_string(row, "declaration")?,
        key: optional_string(row, "key")?,
        position: string(row, "position")?,
        name: string(row, "name")?,
        updated_at: required_date(row, "updated_at")?,
        json: page_json(row)?,
    })
}

#[derive(Clone)]
pub(super) struct Note {
    pub(super) id: String,
    pub(super) page_id: String,
    pub(super) text: String,
    pub(super) mentions: Vec<String>,
    pub(super) stamps: Vec<String>,
    pub(super) created_at: Timestamp,
    pub(super) updated_at: Timestamp,
    pub(super) json: Value,
}

pub(super) fn note(row: &PgRow) -> DbResult<Note> {
    Ok(Note {
        id: string(row, "id")?,
        page_id: string(row, "page_id")?,
        text: string(row, "text")?,
        mentions: strings(row, "mentions")?,
        stamps: strings(row, "stamp_scope_ids")?,
        created_at: required_date(row, "created_at")?,
        updated_at: required_date(row, "updated_at")?,
        json: note_json(row)?,
    })
}

#[derive(Clone)]
pub(super) struct Item {
    pub(super) id: String,
    pub(super) occurred_at: Option<Timestamp>,
    pub(super) position: Option<String>,
    pub(super) item_type: Option<String>,
    pub(super) title: Option<String>,
    pub(super) body: Option<String>,
    pub(super) links: Value,
    pub(super) properties: Option<Value>,
    pub(super) deleted_at: Option<Timestamp>,
    pub(super) json: Value,
}

pub(super) fn item(row: &PgRow) -> DbResult<Item> {
    Ok(Item {
        id: string(row, "id")?,
        occurred_at: optional_date(row, "occurred_at")?,
        position: optional_string(row, "position")?,
        item_type: optional_string(row, "type")?,
        title: optional_string(row, "title")?,
        body: optional_string(row, "body")?,
        links: json_column(row, "links")?,
        properties: optional_json(row, "properties")?,
        deleted_at: optional_date(row, "deleted_at")?,
        json: item_json(row)?,
    })
}

pub(super) async fn fetch_pages(pool: &PgPool, tenant: &Tenant, sql: &str) -> DbResult<Vec<Page>> {
    let bounded =
        format!("SELECT * FROM ({sql}) AS knowledge_pages ORDER BY id LIMIT {MAX_KNOWLEDGE_SCAN}");
    let rows = sqlx::query(&bounded)
        .bind(&tenant.org)
        .bind(&tenant.project)
        .bind(&tenant.key)
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error reading Knowledge pages", cause))?;
    rows.iter().map(page).collect()
}

pub(super) async fn fetch_notes(pool: &PgPool, tenant: &Tenant, sql: &str) -> DbResult<Vec<Note>> {
    let bounded =
        format!("SELECT * FROM ({sql}) AS knowledge_notes ORDER BY id LIMIT {MAX_KNOWLEDGE_SCAN}");
    let rows = sqlx::query(&bounded)
        .bind(&tenant.org)
        .bind(&tenant.project)
        .bind(&tenant.key)
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error reading Knowledge notes", cause))?;
    rows.iter().map(note).collect()
}

pub(super) async fn all_pages(pool: &PgPool, tenant: &Tenant) -> DbResult<Vec<Page>> {
    fetch_pages(pool, tenant, "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL AND merged_into IS NULL").await
}

pub(super) async fn page_by_id(pool: &PgPool, tenant: &Tenant, id: &str) -> DbResult<Option<Page>> {
    let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND deleted_at IS NULL AND merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .fetch_optional(pool).await.map_err(|cause| internal("Error reading Knowledge page", cause))?;
    row.as_ref().map(page).transpose()
}

pub(super) async fn resolve(pool: &PgPool, tenant: &Tenant) -> DbResult<()> {
    let row = sqlx::query("SELECT 1 AS found FROM scarlett_knowledge_instances WHERE org_id=$1 AND project_id=$2 AND knowledge_key=$3")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_optional(pool).await
        .map_err(|cause| internal("Knowledge store unavailable", cause))?;
    if row.is_some() {
        Ok(())
    } else {
        Err(error(
            StatusCode::NOT_FOUND,
            format!("Knowledge {} not found", tenant.key),
        ))
    }
}

pub(super) async fn list_instances(pool: &PgPool, org: &str, project: &str) -> Response {
    let result = sqlx::query("SELECT knowledge_key,id FROM scarlett_knowledge_instances WHERE org_id=$1 AND project_id=$2 ORDER BY knowledge_key LIMIT 1000")
        .bind(org).bind(project).fetch_all(pool).await;
    match result {
        Ok(rows) => {
            let mut instances = Vec::new();
            for row in &rows {
                match (string(row, "knowledge_key"), string(row, "id")) {
                    (Ok(key), Ok(id)) => instances.push(json!({"key":key,"id":id})),
                    (Err(response), _) | (_, Err(response)) => return response,
                }
            }
            json_response(StatusCode::OK, json!({"instances":instances}))
        }
        Err(cause) => internal("Error listing Knowledge instances", cause),
    }
}

pub(super) fn page_cmp(left: &Page, right: &Page) -> std::cmp::Ordering {
    left.position
        .cmp(&right.position)
        .then_with(|| left.id.cmp(&right.id))
}

pub(super) fn note_newest(left: &Note, right: &Note) -> std::cmp::Ordering {
    right
        .created_at
        .cmp(&left.created_at)
        .then_with(|| right.id.cmp(&left.id))
}

pub(super) fn note_oldest(left: &Note, right: &Note) -> std::cmp::Ordering {
    note_newest(right, left)
}

pub(super) fn page_value_with_label(mut value: Value, label: Option<String>) -> Value {
    if let Some(label) = label.filter(|label| !label.is_empty()) {
        value["displayLabel"] = json!(label);
    }
    value
}
