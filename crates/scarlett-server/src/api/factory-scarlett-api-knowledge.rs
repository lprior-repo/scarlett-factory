use axum::{
    Extension,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use jiff::Timestamp;
use url::form_urlencoded;
use futures_util::{Stream, StreamExt};
use scarlett_runtime::knowledge::{
    HitKind, SearchRank, SequenceCursor, compare_positions, compare_search_hits,
    decode_sequence_cursor, encode_sequence_cursor, field_points, search_term_weights,
    search_words, sequence_item_search_text, sequence_type_filter, sequence_type_matches,
    valid_offset_cursor,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, postgres::PgRow};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    convert::Infallible,
    time::{Duration, Instant},
};

use super::Original;
use crate::units::ProjectReads;

#[derive(Clone)]
struct Tenant {
    org: String,
    project: String,
    key: String,
}

type DbResult<T> = Result<T, Response>;
type Params = HashMap<String, Vec<String>>;

const MAX_KNOWLEDGE_SCAN: usize = 5_000;

#[derive(Clone, Copy)]
struct DbTimestamp(Timestamp);

impl sqlx::Type<sqlx::Postgres> for DbTimestamp {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        sqlx::postgres::PgTypeInfo::TIMESTAMPTZ
    }

    fn compatible(ty: &sqlx::postgres::PgTypeInfo) -> bool {
        *ty == sqlx::postgres::PgTypeInfo::TIMESTAMPTZ
    }
}

impl<'r> sqlx::Decode<'r, sqlx::Postgres> for DbTimestamp {
    fn decode(value: sqlx::postgres::PgValueRef<'r>) -> Result<Self, sqlx::error::BoxDynError> {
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

fn date(value: Timestamp) -> String {
    format!("{value:.3}")
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, axum::Json(value)).into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    json_response(status, json!({"error": message.into()}))
}

fn bad_query(field: &str, message: &str) -> Response {
    json_response(StatusCode::BAD_REQUEST, json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}))
}

fn internal(context: &str, cause: sqlx::Error) -> Response {
    tracing::warn!(%cause, "Knowledge request failed: {context}");
    error(StatusCode::INTERNAL_SERVER_ERROR, context)
}

fn decode_error(context: &str, cause: sqlx::Error) -> Response {
    internal(context, cause)
}

fn query_params(uri: &axum::http::Uri) -> Params {
    let mut map = Params::new();
    for (key, value) in form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        map.entry(key.into_owned()).or_default().push(value.into_owned());
    }
    map
}

fn first<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params.get(key).and_then(|values| values.first()).map(String::as_str)
}

fn identifiers(params: &Params, key: &str, maximum: usize) -> Result<Vec<String>, Response> {
    let values = params.get(key).cloned().unwrap_or_default();
    if values.is_empty() || values.len() > maximum || values.iter().any(|value| value.is_empty() || value.chars().count() > 512) {
        return Err(bad_query(key, &format!("Expected 1 to {maximum} non-empty identifiers of at most 512 characters")));
    }
    Ok(values)
}

fn limit(params: &Params, key: &str, default: usize) -> Result<usize, Response> {
    let Some(raw) = first(params, key) else { return Ok(default); };
    raw.parse::<usize>().ok().filter(|value| (1..=100).contains(value))
        .ok_or_else(|| bad_query(key, "Expected an integer from 1 to 100"))
}

fn sql_index(value: usize) -> DbResult<i64> {
    i64::try_from(value)
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Knowledge pagination is out of range"))
}
fn id_param<'a>(params: &'a Params, key: &str) -> Result<Option<&'a str>, Response> {
    let value = first(params, key);
    if value.is_some_and(|value| value.is_empty() || value.chars().count() > 512) {
        return Err(bad_query(key, "Expected an identifier of at most 512 characters"));
    }
    Ok(value)
}

fn timestamp_param(params: &Params, key: &str) -> Result<Option<Timestamp>, Response> {
    first(params, key).map(|value| value
        .parse::<Timestamp>()
        .map_err(|_| bad_query(key, "Invalid ISO date-time"))).transpose()
}

fn offset_cursor(params: &Params, key: &str) -> Result<usize, Response> {
    match first(params, key).filter(|value| !value.is_empty()) {
        Some(value) => valid_offset_cursor(value).map_err(|cause| error(StatusCode::BAD_REQUEST, cause.0)),
        None => Ok(0),
    }
}

fn string(row: &PgRow, name: &str) -> DbResult<String> {
    row.try_get(name).map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn optional_string(row: &PgRow, name: &str) -> DbResult<Option<String>> {
    row.try_get(name).map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn optional_date(row: &PgRow, name: &str) -> DbResult<Option<Timestamp>> {
    row.try_get::<Option<DbTimestamp>, _>(name)
        .map(|value| value.map(|value| value.0))
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn json_column(row: &PgRow, name: &str) -> DbResult<Value> {
    row.try_get(name).map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn optional_json(row: &PgRow, name: &str) -> DbResult<Option<Value>> {
    row.try_get(name).map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn strings(row: &PgRow, name: &str) -> DbResult<Vec<String>> {
    row.try_get(name).map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn optional_strings(row: &PgRow, name: &str) -> DbResult<Option<Vec<String>>> {
    row.try_get(name).map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn required_date(row: &PgRow, name: &str) -> DbResult<Timestamp> {
    row.try_get::<DbTimestamp, _>(name)
        .map(|value| value.0)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))
}

fn insert_optional(object: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value { object.insert(key.to_owned(), value); }
}

fn optional_text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn optional_iso(value: Option<Timestamp>) -> Value {
    value.map_or(Value::Null, |value| Value::String(date(value)))
}

fn page_json(row: &PgRow) -> DbResult<Value> {
    let mut page = Map::new();
    page.insert("id".into(), json!(string(row, "id")?));
    page.insert("scopeId".into(), json!(string(row, "scope_id")?));
    page.insert("parentId".into(), optional_text(optional_string(row, "parent_id")?));
    page.insert("isScope".into(), json!(row.try_get::<bool, _>("is_scope").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?));
    for (column, field) in [("address", "address"), ("declaration", "declaration"), ("key", "key"), ("description", "description"), ("body", "body"), ("schema", "schema"), ("type", "type")] {
        insert_optional(&mut page, field, optional_string(row, column)?.map(Value::String));
    }
    page.insert("position".into(), json!(string(row, "position")?));
    page.insert("name".into(), json!(string(row, "name")?));
    insert_optional(&mut page, "properties", optional_json(row, "properties")?);
    insert_optional(&mut page, "requireStrictPages", row.try_get::<Option<bool>, _>("require_strict_pages").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?.map(Value::Bool));
    page.insert("version".into(), json!(row.try_get::<i32, _>("version").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?));
    page.insert("createdBy".into(), json_column(row, "created_by")?);
    page.insert("updatedBy".into(), json_column(row, "updated_by")?);
    page.insert("createdAt".into(), json!(date(required_date(row, "created_at")?)));
    page.insert("updatedAt".into(), json!(date(required_date(row, "updated_at")?)));
    insert_optional(&mut page, "occurredAt", optional_date(row, "occurred_at")?.map(|value| Value::String(date(value))));
    insert_optional(&mut page, "deletedAt", optional_date(row, "deleted_at")?.map(|value| Value::String(date(value))));
    insert_optional(&mut page, "deletedBy", optional_string(row, "deleted_by")?.map(Value::String));
    insert_optional(&mut page, "mergedInto", optional_string(row, "merged_into")?.map(Value::String));
    Ok(Value::Object(page))
}

fn note_json(row: &PgRow) -> DbResult<Value> {
    let mut note = Map::new();
    note.insert("id".into(), json!(string(row, "id")?));
    note.insert("pageId".into(), json!(string(row, "page_id")?));
    note.insert("text".into(), json!(string(row, "text")?));
    insert_optional(&mut note, "when", optional_date(row, "when_at")?.map(|value| Value::String(date(value))));
    note.insert("stampScopeIds".into(), json!(strings(row, "stamp_scope_ids")?));
    note.insert("mentions".into(), json!(strings(row, "mentions")?));
    note.insert("provenance".into(), json_column(row, "provenance")?);
    note.insert("version".into(), json!(row.try_get::<i32, _>("version").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?));
    note.insert("createdAt".into(), json!(date(required_date(row, "created_at")?)));
    note.insert("updatedAt".into(), json!(date(required_date(row, "updated_at")?)));
    insert_optional(&mut note, "deletedAt", optional_date(row, "deleted_at")?.map(|value| Value::String(date(value))));
    insert_optional(&mut note, "deletedBy", optional_string(row, "deleted_by")?.map(Value::String));
    Ok(Value::Object(note))
}

fn pin_json(row: &PgRow) -> DbResult<Value> {
    let mut pin = Map::new();
    pin.insert("id".into(), json!(string(row, "id")?));
    pin.insert("pageId".into(), json!(string(row, "page_id")?));
    pin.insert("kind".into(), json!(string(row, "kind")?));
    insert_optional(&mut pin, "depth", row.try_get::<Option<i32>, _>("depth").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?.map(|value| json!(value)));
    pin.insert("audience".into(), json!(strings(row, "audience")?));
    pin.insert("createdBy".into(), json!(string(row, "created_by")?));
    pin.insert("createdAt".into(), json!(date(required_date(row, "created_at")?)));
    pin.insert("updatedAt".into(), json!(date(required_date(row, "updated_at")?)));
    Ok(Value::Object(pin))
}

fn sequence_json(row: &PgRow) -> DbResult<Value> {
    let schema = match optional_json(row, "item_schema")? {
        Some(Value::String(value)) => Value::String(value),
        _ => Value::Null,
    };
    Ok(json!({"orderBy":string(row,"order_by")?,"itemSchema":schema}))
}

fn item_json(row: &PgRow) -> DbResult<Value> {
    let placement = match optional_json(row, "placement_identity")? {
        Some(Value::String(value)) => Value::String(value),
        _ => Value::Null,
    };
    Ok(json!({
        "id":string(row,"id")?,"sequenceId":string(row,"sequence_id")?,
        "externalId":string(row,"external_id")?,"occurredAt":optional_iso(optional_date(row,"occurred_at")?),
        "position":optional_text(optional_string(row,"position")?),"writtenAt":date(required_date(row,"written_at")?),
        "editedAt":optional_iso(optional_date(row,"edited_at")?),"deletedAt":optional_iso(optional_date(row,"deleted_at")?),
        "type":optional_text(optional_string(row,"type")?),"title":optional_text(optional_string(row,"title")?),
        "body":optional_text(optional_string(row,"body")?),"links":json_column(row,"links")?,
        "properties":optional_json(row,"properties")?.unwrap_or(Value::Null),
        "version":row.try_get::<i32,_>("version").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?,
        "writtenBy":string(row,"written_by")?,"pageId":optional_text(optional_string(row,"page_id")?),
        "placementIdentity":placement,"stampScopeIds":optional_strings(row,"stamp_scope_ids")?
    }))
}

#[derive(Clone)]
struct Page {
    id: String,
    scope_id: String,
    parent_id: Option<String>,
    is_scope: bool,
    address: Option<String>,
    declaration: Option<String>,
    key: Option<String>,
    position: String,
    name: String,
    updated_at: Timestamp,
    json: Value,
}

fn page(row: &PgRow) -> DbResult<Page> {
    Ok(Page {
        id: string(row, "id")?,
        scope_id: string(row, "scope_id")?,
        parent_id: optional_string(row, "parent_id")?,
        is_scope: row.try_get("is_scope").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?,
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
struct Note {
    id: String,
    page_id: String,
    text: String,
    mentions: Vec<String>,
    stamps: Vec<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    json: Value,
}

fn note(row: &PgRow) -> DbResult<Note> {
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
struct Item {
    id: String,
    occurred_at: Option<Timestamp>,
    position: Option<String>,
    item_type: Option<String>,
    title: Option<String>,
    body: Option<String>,
    links: Value,
    properties: Option<Value>,
    deleted_at: Option<Timestamp>,
    json: Value,
}

fn item(row: &PgRow) -> DbResult<Item> {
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

async fn fetch_pages(pool: &PgPool, tenant: &Tenant, sql: &str) -> DbResult<Vec<Page>> {
    let bounded = format!("SELECT * FROM ({sql}) AS knowledge_pages ORDER BY id LIMIT {MAX_KNOWLEDGE_SCAN}");
    let rows = sqlx::query(&bounded).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge pages", cause))?;
    rows.iter().map(page).collect()
}

async fn fetch_notes(pool: &PgPool, tenant: &Tenant, sql: &str) -> DbResult<Vec<Note>> {
    let bounded = format!("SELECT * FROM ({sql}) AS knowledge_notes ORDER BY id LIMIT {MAX_KNOWLEDGE_SCAN}");
    let rows = sqlx::query(&bounded).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge notes", cause))?;
    rows.iter().map(note).collect()
}

async fn all_pages(pool: &PgPool, tenant: &Tenant) -> DbResult<Vec<Page>> {
    fetch_pages(pool, tenant, "SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL AND merged_into IS NULL").await
}

async fn page_by_id(pool: &PgPool, tenant: &Tenant, id: &str) -> DbResult<Option<Page>> {
    let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND deleted_at IS NULL AND merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .fetch_optional(pool).await.map_err(|cause| internal("Error reading Knowledge page", cause))?;
    row.as_ref().map(page).transpose()
}

async fn resolve(pool: &PgPool, tenant: &Tenant) -> DbResult<()> {
    let row = sqlx::query("SELECT 1 AS found FROM scarlett_knowledge_instances WHERE org_id=$1 AND project_id=$2 AND knowledge_key=$3")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_optional(pool).await
        .map_err(|cause| internal("Knowledge store unavailable", cause))?;
    if row.is_some() { Ok(()) } else { Err(error(StatusCode::NOT_FOUND, format!("Knowledge {} not found", tenant.key))) }
}

async fn list_instances(pool: &PgPool, org: &str, project: &str) -> Response {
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

fn page_cmp(left: &Page, right: &Page) -> std::cmp::Ordering {
    left.position.cmp(&right.position).then_with(|| left.id.cmp(&right.id))
}

fn note_newest(left: &Note, right: &Note) -> std::cmp::Ordering {
    right.created_at.cmp(&left.created_at).then_with(|| right.id.cmp(&left.id))
}

fn note_oldest(left: &Note, right: &Note) -> std::cmp::Ordering {
    note_newest(right, left)
}

fn page_value_with_label(mut value: Value, label: Option<String>) -> Value {
    if let Some(label) = label.filter(|label| !label.is_empty()) { value["displayLabel"] = json!(label); }
    value
}

async fn declarations(pool: &PgPool, tenant: &Tenant) -> DbResult<Vec<(String, Value)>> {
    let rows = sqlx::query("SELECT declaration_key,config FROM scarlett_knowledge_scope_declarations WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 ORDER BY declaration_key LIMIT 1000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge declarations", cause))?;
    rows.iter().map(|row| Ok((string(row, "declaration_key")?, json_column(row, "config")?))).collect()
}

fn decode_component(value:&str)->String{
    let mut bytes=Vec::new();
    let raw=value.as_bytes();
    let mut index=0;
    while index<raw.len(){
        if raw[index]==b'%'&&index+2<raw.len(){
            if let(Ok(high),Ok(low))=(char::from(raw[index+1]).to_digit(16).ok_or(()),char::from(raw[index+2]).to_digit(16).ok_or(())){
                bytes.push((high*16+low)as u8);index+=3;continue;
            }
        }
        bytes.push(raw[index]);index+=1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn declaration_match<'a>(declarations: &'a [(String, Value)], address: &str) -> Option<(&'a str, &'a Value, HashMap<String, String>, bool)> {
    let mut best: Option<(usize, &str, &Value, HashMap<String, String>, bool)> = None;
    for (key, config) in declarations {
        let concrete = key == address;
        let mut params = HashMap::new();
        let matched = if concrete { true } else {
            let pattern: Vec<&str> = key.split(':').collect();
            let actual: Vec<&str> = address.split(':').collect();
            if pattern.len() != actual.len() { continue; }
            let mut valid = true;
            for (pattern, actual) in pattern.iter().zip(actual.iter()) {
                if let Some(name) = pattern.strip_prefix('$') {
                    if actual.is_empty() { valid = false; break; }
                    let decoded = decode_component(actual);
                    params.insert(name.to_owned(), decoded);
                } else if pattern != actual { valid = false; break; }
            }
            valid
        };
        if !matched { continue; }
        let specificity = if concrete { usize::MAX } else { key.len() };
        if best.as_ref().is_none_or(|(current, ..)| specificity > *current) {
            best = Some((specificity, key, config, params, concrete));
        }
    }
    best.map(|(_, key, config, params, concrete)| (key, config, params, concrete))
}

fn substitute_label(label: &str, params: &HashMap<String, String>) -> String {
    let mut output = String::new();
    let mut rest = label;
    while let Some(start) = rest.find('$') {
        output.push_str(&rest[..start]);
        let token = &rest[start + 1..];
        let length = token.char_indices().take_while(|(index, character)| {
            if *index == 0 { character.is_ascii_alphabetic() || *character == '_' } else { character.is_ascii_alphanumeric() || *character == '_' }
        }).map(|(index, character)| index + character.len_utf8()).last().unwrap_or(0);
        if length == 0 { output.push('$'); rest = token; continue; }
        let name = &token[..length];
        output.push_str(params.get(name).map(String::as_str).unwrap_or(&rest[start..start + length + 1]));
        rest = &token[length..];
    }
    output.push_str(rest);
    output
}

async fn display_label(pool: &PgPool, tenant: &Tenant, page: &Page) -> DbResult<Option<String>> {
    if !page.is_scope { return Ok(None); }
    let Some(address) = &page.address else { return Ok(None); };
    let declarations = declarations(pool, tenant).await?;
    let Some((_, config, params, _)) = declaration_match(&declarations, address) else { return Ok(None); };
    Ok(config.get("displayLabel").and_then(Value::as_str).map(|label| substitute_label(label, &params)))
}

async fn labelled_page(pool: &PgPool, tenant: &Tenant, page: &Page) -> DbResult<Value> {
    Ok(page_value_with_label(page.json.clone(), display_label(pool, tenant, page).await?))
}

async fn sequence_summary(pool: &PgPool, tenant: &Tenant, page: &Page) -> DbResult<Option<Value>> {
    if page.is_scope { return Ok(None); }
    let row = sqlx::query("SELECT order_by,(SELECT count(*) FROM scarlett_knowledge_sequence_items i WHERE i.org_id=s.org_id AND i.project_id=s.project_id AND i.instance_key=s.instance_key AND i.sequence_id=s.page_id AND i.deleted_at IS NULL) AS item_count FROM scarlett_knowledge_sequences s WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge sequence", cause))?;
    row.as_ref().map(|row| Ok(json!({"orderBy":string(row,"order_by")?,"itemCount":row.try_get::<i64,_>("item_count").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?}))).transpose()
}

async fn tree(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match tree_result(pool, tenant, params).await { Ok(body) => json_response(StatusCode::OK, body), Err(response) => response }
}

async fn tree_result(pool: &PgPool, tenant: &Tenant, params: &Params) -> DbResult<Value> {
    let parent = id_param(params, "parentId")?;
    let size = limit(params, "limit", 100)?;
    let cursor = first(params, "cursor").filter(|value| !value.is_empty());
    let offset = offset_cursor(params, "cursor")?;
    if let Some(parent) = parent {
        if page_by_id(pool, tenant, parent).await?.is_none() { return Ok(json!({"pages":[],"truncated":false})); }
    }
    if parent.is_none() && cursor.is_some() { return Ok(json!({"pages":[],"truncated":false})); }
    let mut selected = Vec::new();
    let mut truncated = false;
    if cursor.is_none() {
        let rows = match parent {
            Some(parent) => sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND is_scope AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position,id LIMIT 1001")
                .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(parent).fetch_all(pool).await,
            None => sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND is_scope AND parent_id IS NULL AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position,id LIMIT 1001")
                .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await,
        }.map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        truncated = rows.len() > 1000;
        for row in rows.iter().take(1000) { selected.push((page(row)?, truncated)); }
    }
    let mut next = None;
    if let Some(parent) = parent {
        let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND NOT is_scope AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position,id LIMIT $5 OFFSET $6")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(parent)
            .bind(sql_index(size.saturating_add(1))?).bind(sql_index(offset)?).fetch_all(pool).await
            .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        if rows.len() > size { next = Some(offset.saturating_add(size).to_string()); }
        selected.extend(rows.iter().take(size).map(|row| page(row).map(|page| (page, false))).collect::<DbResult<Vec<_>>>()?);
    }
    let mut pages = Vec::new();
    for (page, capped) in selected {
        let mut value = labelled_page(pool, tenant, &page).await?;
        let count = sqlx::query("SELECT count(*) AS count FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).fetch_one(pool).await
            .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        value["childCount"] = json!(count.try_get::<i64,_>("count").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?);
        if capped { value["childCountCapped"] = json!(true); }
        if parent.is_some() {
            if let Some(sequence) = sequence_summary(pool, tenant, &page).await? { value["sequence"] = sequence; }
        }
        pages.push(value);
    }
    let mut body = json!({"pages":pages,"truncated":truncated});
    if let Some(next) = next { body["nextCursor"] = json!(next); }
    Ok(body)
}

async fn resolve_page(pool: &PgPool, tenant: &Tenant, reference: &str) -> DbResult<Option<Page>> {
    if let Some(page) = page_by_id(pool, tenant, reference).await? { return Ok(Some(page)); }
    if !reference.contains(':') { return Ok(None); }
    let (address, path) = reference.split_once('#').map_or((reference, None), |(address, path)| (address, Some(path)));
    let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND address=$4 AND is_scope AND deleted_at IS NULL AND merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(address).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let Some(row) = row else { return Ok(None); };
    let scope = page(&row)?;
    let Some(path) = path else { return Ok(Some(scope)); };
    let mut current = scope;
    for key in path.split('/') {
        if key.is_empty() { return Ok(None); }
        let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND key=$5 AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&current.id).bind(key).fetch_optional(pool).await
            .map_err(|cause| internal("Error reading Knowledge page", cause))?;
        let Some(row) = row else { return Ok(None); };
        current = page(&row)?;
    }
    Ok(Some(current))
}

async fn page_view(pool: &PgPool, tenant: &Tenant, reference: &str, params: &Params) -> Response {
    match page_view_result(pool, tenant, reference, params).await { Ok(body) => json_response(StatusCode::OK, body), Err(response) => response }
}

async fn page_view_result(pool: &PgPool, tenant: &Tenant, reference: &str, params: &Params) -> DbResult<Value> {
    let size = limit(params, "noteLimit", 50)?;
    let offset = offset_cursor(params, "noteCursor")?;
    let Some(page) = resolve_page(pool, tenant, reference).await? else { return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found")); };
    let id = page.id.as_str();
    let note_rows = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $5 OFFSET $6")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .bind(sql_index(size.saturating_add(1))?).bind(sql_index(offset)?).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let next = (note_rows.len() > size).then(|| offset.saturating_add(size).to_string());
    let notes = note_rows.iter().take(size).map(note).collect::<DbResult<Vec<_>>>()?;
    let mentioned_rows = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id<>$4 AND $4=ANY(mentions) AND deleted_at IS NULL ORDER BY created_at DESC,id DESC LIMIT 50")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let mentioned = mentioned_rows.iter().map(note).collect::<DbResult<Vec<_>>>()?;
    let pin = sqlx::query("SELECT * FROM scarlett_knowledge_pins WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4 AND kind='page' ORDER BY created_at DESC,id DESC LIMIT 1")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let pin = pin.as_ref().map(pin_json).transpose()?;
    let mut ancestors = Vec::new();
    let mut parent = page.parent_id.clone();
    let mut seen = HashSet::from([id.to_owned()]);
    while let Some(parent_id) = parent {
        if !seen.insert(parent_id.clone()) || seen.len() > 1000 { break; }
        let Some(row) = page_by_id(pool, tenant, &parent_id).await? else { break; };
        parent = row.parent_id.clone();
        ancestors.push(labelled_page(pool, tenant, &row).await?);
    }
    ancestors.reverse();
    let excluded: HashSet<String> = std::iter::once(id.to_owned()).chain(ancestors.iter().filter_map(|page| page["id"].as_str().map(str::to_owned))).collect();
    let mut related_ids = HashSet::from([page.scope_id.clone()]);
    for note in notes.iter().chain(mentioned.iter()) {
        related_ids.insert(note.page_id.clone());
        related_ids.extend(note.mentions.iter().cloned());
        related_ids.extend(note.stamps.iter().cloned());
    }
    related_ids.retain(|related| !excluded.contains(related));
    let mut related = Vec::new();
    for related_id in related_ids {
        if let Some(page) = page_by_id(pool, tenant, &related_id).await? { related.push(labelled_page(pool, tenant, &page).await?); }
    }
    let sequence = sqlx::query("SELECT * FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let mut body = json!({
        "page":labelled_page(pool,tenant,&page).await?,"ancestors":ancestors,
        "notes":notes.iter().map(|note|note.json.clone()).collect::<Vec<_>>(),"pin":pin,
        "related":related,"mentionedBy":mentioned.iter().map(|note|note.json.clone()).collect::<Vec<_>>()
    });
    if let Some(next) = next { body["notesNextCursor"] = json!(next); }
    if let Some(sequence) = sequence.as_ref() { body["sequence"] = sequence_json(sequence)?; }
    Ok(body)
}

#[derive(Clone)]
struct Link {
    source_page: String,
    source_item: Option<String>,
    kind: String,
    target_page: Option<String>,
    target_item: Option<String>,
    count: i32,
}

fn link(row: &PgRow) -> DbResult<Link> {
    Ok(Link {
        source_page: string(row,"source_page_id")?,source_item:optional_string(row,"source_item_id")?,
        kind:string(row,"kind")?,target_page:optional_string(row,"to_page_id")?,
        target_item:optional_string(row,"to_item_id")?,
        count:row.try_get("count").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?,
    })
}

async fn all_links(pool: &PgPool, tenant: &Tenant) -> DbResult<Vec<Link>> {
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_links WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 ORDER BY source_page_id,source_item_id,kind,to_page_id,to_item_id,id LIMIT 5000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge links",cause))?;
    rows.iter().map(link).collect()
}

async fn link_counts(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match link_counts_result(pool, tenant, params).await { Ok(body) => json_response(StatusCode::OK, body), Err(response) => response }
}

fn visible_links(links:&[Link],live:&HashSet<String>,notes:&[Note])->Vec<(String,String,String,i32)>{
    let mut edges:HashMap<(String,String,String),i32>=HashMap::new();
    for link in links {
        let Some(target)=&link.target_page else{continue;};
        if !live.contains(&link.source_page)||!live.contains(target)||link.source_page==*target { continue; }
        *edges.entry((link.source_page.clone(),target.clone(),link.kind.clone())).or_default()+=link.count;
    }
    for note in notes {
        if !live.contains(&note.page_id) { continue; }
        let mut mentions=note.mentions.clone();
        mentions.sort();
        mentions.dedup();
        for target in mentions {
            if !live.contains(&target)||note.page_id==target { continue; }
            *edges.entry((note.page_id.clone(),target,"note".to_owned())).or_default()+=1;
        }
    }
    let mut edges:Vec<(String,String,String,i32)>=edges.into_iter().map(|((from,to,kind),count)|(from,to,kind,count)).collect();
    edges.sort_by(|left,right|left.0.cmp(&right.0).then_with(||left.1.cmp(&right.1)).then_with(||match(left.2.as_str(),right.2.as_str()){("body","note")=>std::cmp::Ordering::Less,("note","body")=>std::cmp::Ordering::Greater,_=>std::cmp::Ordering::Equal}));
    edges
}

async fn link_counts_result(pool: &PgPool, tenant: &Tenant, params: &Params) -> DbResult<Value> {
    let ids=identifiers(params, "pageId", 200)?;
    let mut ids=ids.into_iter().collect::<HashSet<_>>().into_iter().collect::<Vec<_>>();
    ids.sort();
    let pages = all_pages(pool, tenant).await?;
    let live: HashSet<String> = pages.iter().map(|page| page.id.clone()).collect();
    let notes=fetch_notes(pool,tenant,"SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL").await?;
    let edges=visible_links(&all_links(pool, tenant).await?,&live,&notes);
    let mut counts = Map::new();
    for id in &ids {
        let mut incoming = HashSet::new();
        let mut outgoing = HashSet::new();
        if live.contains(id) {
            for (from,to,_,_) in &edges {
                if to==id { incoming.insert(from.clone()); }
                if from==id { outgoing.insert(to.clone()); }
            }
        }
        counts.insert(id.clone(), json!({"in":incoming.len(),"out":outgoing.len()}));
    }
    Ok(json!({"counts":counts}))
}

async fn page_links(pool: &PgPool, tenant: &Tenant, id: &str, params: &Params) -> Response {
    match page_links_result(pool, tenant, id, params).await { Ok(body) => json_response(StatusCode::OK, body), Err(response) => response }
}

async fn page_links_result(pool: &PgPool, tenant: &Tenant, id: &str, params: &Params) -> DbResult<Value> {
    let direction = first(params,"direction").unwrap_or("both");
    if !["in","out","both"].contains(&direction) { return Err(bad_query("direction","Invalid enum value")); }
    let pages = all_pages(pool,tenant).await?;
    let live: HashMap<String,Page> = pages.into_iter().map(|page|(page.id.clone(),page)).collect();
    let live_set:HashSet<String>=live.keys().cloned().collect();
    if !live_set.contains(id) { return Ok(json!({"edges":[],"pages":[],"truncated":false})); }
    let notes=fetch_notes(pool,tenant,"SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL").await?;
    let mut edges:Vec<(String,String,String,i32)> = visible_links(&all_links(pool,tenant).await?,&live_set,&notes).into_iter().filter(|(from,to,_,_)|
        (direction!="in" && from==id) || (direction!="out" && to==id)
    ).collect();
    let truncated = edges.len()>200;
    edges.truncate(200);
    let mut other = HashSet::new();
    for (from,to,_,_) in &edges {
        if from!=id { other.insert(from.clone()); }
        if to!=id { other.insert(to.clone()); }
    }
    let mut other_pages = Vec::new();
    for id in other { if let Some(page)=live.get(&id) { other_pages.push(labelled_page(pool,tenant,page).await?); } }
    other_pages.sort_by(|left,right|left["id"].as_str().cmp(&right["id"].as_str()));
    Ok(json!({"edges":edges.iter().map(|(from,to,kind,count)|json!({"fromPageId":from,"toPageId":to,"kind":kind,"count":count})).collect::<Vec<_>>(),"pages":other_pages,"truncated":truncated}))
}

async fn graph(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match graph_result(pool,tenant,params).await { Ok(body)=>json_response(StatusCode::OK,body),Err(response)=>response }
}

async fn graph_result(pool: &PgPool, tenant: &Tenant, params: &Params) -> DbResult<Value> {
    let root = id_param(params,"rootId")?;
    let maximum = match first(params,"maxPages") {
        None=>200,
        Some(raw)=>match raw.parse::<usize>().ok().filter(|value|(1..=500).contains(value)){Some(value)=>value,None=>return Err(bad_query("maxPages","Expected an integer from 1 to 500"))},
    };
    let all = all_pages(pool,tenant).await?;
    let by_id: HashMap<String,Page> = all.into_iter().map(|page|(page.id.clone(),page)).collect();
    let mut queue = VecDeque::new();
    let mut walked = Vec::new();
    let mut walked_set = HashSet::new();
    if let Some(root)=root {
        if !by_id.contains_key(root) { return Err(error(StatusCode::NOT_FOUND,"Knowledge page not found")); }
        queue.push_back(root.to_owned());
    } else {
        let mut roots:Vec<Page>=by_id.values().filter(|page|page.is_scope&&page.parent_id.is_none()).cloned().collect();
        roots.sort_by(page_cmp);
        queue.extend(roots.into_iter().map(|page|page.id));
    }
    let mut edges = Vec::new();
    let mut truncated = false;
    while let Some(id)=queue.pop_front() {
        if walked_set.contains(&id) { continue; }
        if walked.len()>=maximum { truncated=true; break; }
        walked_set.insert(id.clone());
        walked.push(id.clone());
        let Some(parent)=by_id.get(&id) else { continue; };
        let mut children:Vec<Page>=by_id.values().filter(|page|page.parent_id.as_deref()==Some(id.as_str())&&(!page.is_scope||parent.is_scope)).cloned().collect();
        children.sort_by(|left,right|right.is_scope.cmp(&left.is_scope).then_with(||page_cmp(left,right)));
        for child in children {
            if walked_set.contains(&child.id) { continue; }
            if walked.len()+queue.len()>=maximum { truncated=true; break; }
            edges.push(json!({"source":id,"target":child.id,"kind":"parent"}));
            queue.push_back(child.id);
        }
    }
    let notes=fetch_notes(pool,tenant,"SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL").await?;
    let mut mention_counts:BTreeMap<(String,String),i64>=BTreeMap::new();
    let mut outside_wanted=Vec::new();
    let mut outside_seen=HashSet::new();
    let mut notes_read=0usize;
    'sources: for source in &walked {
        let mut notes:Vec<Note>=notes.iter().filter(|note|note.page_id==*source).cloned().collect();
        notes.sort_by(note_oldest);
        for note in notes {
            if notes_read>=5000 { truncated=true; break 'sources; }
            notes_read+=1;
            let mut targets=note.mentions.clone();
            targets.sort(); targets.dedup();
            for target in targets {
                if target==*source { continue; }
                *mention_counts.entry((source.clone(),target.clone())).or_default()+=1;
                if !walked_set.contains(&target) && outside_seen.insert(target.clone()) { outside_wanted.push(target); }
            }
        }
    }
    let mut included=walked.clone();
    let mut outside=Vec::new();
    for id in outside_wanted {
        if !by_id.contains_key(&id) { continue; }
        if outside.len()>=50 { truncated=true; break; }
        outside.push(id.clone());
        included.push(id);
    }
    for ((source,target),count) in mention_counts {
        if included.contains(&source)&&included.contains(&target) { edges.push(json!({"source":source,"target":target,"kind":"mention","count":count})); }
    }
    let mut pages=Vec::new();
    for id in &included {
        if let Some(page)=by_id.get(id) {
            let mut value=labelled_page(pool,tenant,page).await?;
            if let Some(sequence)=sequence_summary(pool,tenant,page).await? { value["sequence"]=sequence; }
            pages.push(value);
        }
    }
    let pin_rows=sqlx::query("SELECT page_id FROM scarlett_knowledge_pins WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND kind='page' ORDER BY page_id LIMIT 1000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge graph",cause))?;
    let pinned_ids:HashSet<String>=pin_rows.iter().map(|row|string(row,"page_id")).collect::<DbResult<_>>()?;
    let pinned=included.iter().filter(|id|pinned_ids.contains(*id)).cloned().collect::<Vec<_>>();
    let (grants,denials)=scope_access(pool,tenant,&by_id,&included).await?;
    let mut body=json!({"pages":pages,"outsideIds":outside,"edges":edges,"pinnedIds":pinned,"truncated":truncated,"grants":grants});
    if !denials.is_empty(){body["denials"]=json!(denials);}
    Ok(body)
}

fn bind_principal(principal:&str,params:&HashMap<String,String>)->String{
    let mut output=principal.to_owned();
    for(name,value)in params{output=output.replace(&format!("${name}"),value);}
    output
}

async fn scope_access(pool:&PgPool,tenant:&Tenant,pages:&HashMap<String,Page>,included:&[String])->DbResult<(Vec<Value>,Vec<Value>)>{
    let declarations=declarations(pool,tenant).await?;
    let mut grants=Vec::new();
    let mut denials=Vec::new();
    for id in included {
        let Some(page)=pages.get(id)else{continue;};
        if !page.is_scope{continue;}
        let Some(address)=&page.address else{continue;};
        let Some((key,config,params,_))=declaration_match(&declarations,address)else{continue;};
        let empty=Vec::new();
        let access=config.get("access").and_then(Value::as_array).unwrap_or(&empty);
        for rule in access {
            let Some(principal)=rule.get("principal").and_then(Value::as_str)else{continue;};
            if principal=="self"{continue;}
            let principal=bind_principal(principal,&params);
            if principal==*address{continue;}
            let role=rule.get("role").and_then(Value::as_str).unwrap_or("viewer");
            let principal_id=pages.values().find(|page|page.address.as_deref()==Some(principal.as_str())).map(|page|page.id.clone());
            if role=="none"{
                let mut denial=json!({"principal":principal,"target":id,"declaredOn":key});
                if let Some(principal_id)=principal_id{denial["principalId"]=json!(principal_id);}
                if let Some(label)=pages.values().find(|page|page.address.as_deref()==Some(principal.as_str())).map(|page|page.id.clone()){
                    if let Some(scope)=pages.get(&label){if let Some(text)=display_label(pool,tenant,scope).await?{denial["principalLabel"]=json!(text);}}
                }
                denials.push(denial);
            }else{
                let mut grant=json!({"principal":principal,"target":id,"role":role});
                if let Some(principal_id)=principal_id{grant["principalId"]=json!(principal_id);}
                grants.push(grant);
            }
        }
    }
    Ok((grants,denials))
}

fn contains_word(text:&str,word:&str)->bool{text.to_lowercase().contains(word)}

async fn search(pool:&PgPool,tenant:&Tenant,params:&Params)->Response{
    match search_result(pool,tenant,params).await{Ok(body)=>json_response(StatusCode::OK,body),Err(response)=>response}
}

async fn search_result(pool:&PgPool,tenant:&Tenant,params:&Params)->DbResult<Value>{
    let query=match first(params,"q"){Some(query)if !query.is_empty()&&query.chars().count()<=200=>query,_=>return Err(bad_query("q","Expected 1 to 200 characters"))};
    let words=search_words(query).map_err(|cause|error(StatusCode::BAD_REQUEST,cause.0))?;
    let size=limit(params,"limit",20)?;
    let scopes=match params.get("scopeId"){None=>Vec::new(),Some(_)=>identifiers(params,"scopeId",20)?};
    if words.is_empty(){return Ok(json!({"results":[]}));}
    let phrase=scarlett_runtime::knowledge::canonical_name(query);
    let pages=all_pages(pool,tenant).await?.into_iter().filter(|page|!page.is_scope&&(scopes.is_empty()||scopes.contains(&page.scope_id))).collect::<Vec<_>>();
    let page_ids:HashSet<String>=pages.iter().map(|page|page.id.clone()).collect();
    let notes=fetch_notes(pool,tenant,"SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL").await?
        .into_iter().filter(|note|page_ids.contains(&note.page_id)).collect::<Vec<_>>();
    let page_by_id:HashMap<String,&Page>=pages.iter().map(|page|(page.id.clone(),page)).collect();
    let df=words.iter().map(|word|{
        pages.iter().filter(|page|{
            let name=page.json["name"].as_str().unwrap_or_default();
            let description=page.json["description"].as_str().unwrap_or_default();
            let body=page.json["body"].as_str().unwrap_or_default();
            contains_word(name,word)||contains_word(description,word)||contains_word(body,word)
        }).count() as u64+notes.iter().filter(|note|contains_word(&note.text,word)).count() as u64
    }).collect::<Vec<_>>();
    let weights=search_term_weights(&df,(pages.len()+notes.len())as u64);
    let mut ranked=Vec::new();
    for page in &pages{
        let name=page.json["name"].as_str().unwrap_or_default();
        let description=page.json["description"].as_str().unwrap_or_default();
        let body=page.json["body"].as_str().unwrap_or_default();
        let mut matched=0;let mut score=0;let mut points=0;
        for(index,word)in words.iter().enumerate(){
            let field=field_points(contains_word(name,word),contains_word(description,word)&&!contains_word(name,word),contains_word(body,word)&&!contains_word(name,word)&&!contains_word(description,word));
            if field>0{matched+=1;score+=weights[index];points+=field;}
        }
        if matched==0{continue;}
        let tier=if scarlett_runtime::knowledge::canonical_name(name).contains(&phrase){0}else{1};
        ranked.push((SearchRank{tier,score,matched,points,updated_at:page.updated_at,kind:HitKind::Page,id:page.id.clone()},0usize));
    }
    for(index,note)in notes.iter().enumerate(){
        let mut matched=0;let mut score=0;
        for(word_index,word)in words.iter().enumerate(){if contains_word(&note.text,word){matched+=1;score+=weights[word_index];}}
        if matched==0{continue;}
        ranked.push((SearchRank{tier:1,score,matched,points:matched,updated_at:note.updated_at,kind:HitKind::Note,id:note.id.clone()},index+1));
    }
    ranked.sort_by(|left,right|compare_search_hits(&left.0,&right.0));
    let mut results=Vec::new();
    for(rank,note_index)in ranked.into_iter().take(size){
        if rank.kind==HitKind::Page{
            let Some(page)=pages.iter().find(|page|page.id==rank.id)else{continue;};
            results.push(json!({"type":"page","page":labelled_page(pool,tenant,page).await?}));
        }else{
            let Some(note)=note_index.checked_sub(1).and_then(|index|notes.get(index))else{continue;};
            let Some(page)=page_by_id.get(&note.page_id)else{continue;};
            results.push(json!({"type":"note","note":note.json,"page":labelled_page(pool,tenant,page).await?}));
        }
    }
    Ok(json!({"results":results}))
}

async fn activity(pool:&PgPool,tenant:&Tenant,params:&Params)->Response{
    match activity_result(pool,tenant,params).await{Ok(body)=>json_response(StatusCode::OK,body),Err(response)=>response}
}

async fn activity_result(pool:&PgPool,tenant:&Tenant,params:&Params)->DbResult<Value>{
    let size=limit(params,"limit",25)?;
    let offset=offset_cursor(params,"cursor")?;
    let scope=id_param(params,"scopeId")?;
    let page_filter=id_param(params,"pageId")?;
    let rows=sqlx::query("SELECT a.*,p.scope_id AS readable_scope_id FROM scarlett_knowledge_activity a JOIN scarlett_knowledge_pages p ON p.org_id=a.org_id AND p.project_id=a.project_id AND p.instance_key=a.instance_key AND p.id=a.page_id AND p.deleted_at IS NULL AND p.merged_into IS NULL WHERE a.org_id=$1 AND a.project_id=$2 AND a.instance_key=$3 AND ($4::text IS NULL OR p.scope_id=$4) AND ($5::text IS NULL OR a.page_id=$5) AND (a.note_id IS NULL OR EXISTS (SELECT 1 FROM scarlett_knowledge_notes n WHERE n.org_id=a.org_id AND n.project_id=a.project_id AND n.instance_key=a.instance_key AND n.id=a.note_id AND n.deleted_at IS NULL)) ORDER BY a.created_at DESC,a.id DESC LIMIT $6 OFFSET $7")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(scope).bind(page_filter)
        .bind(sql_index(size.saturating_add(1))?).bind(sql_index(offset)?).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge activity",cause))?;
    let next=(rows.len()>size).then(||offset.saturating_add(size).to_string());
    let mut events=Vec::new();
    for row in rows.iter().take(size){
        let mut event=json!({"id":string(row,"id")?,"action":string(row,"action")?,"scopeId":string(row,"readable_scope_id")?,"pageId":string(row,"page_id")?,"provenance":json_column(row,"provenance")?,"createdAt":date(required_date(row,"created_at")?)});
        if let Some(note_id)=optional_string(row,"note_id")?{event["noteId"]=json!(note_id);}
        events.push(event);
    }
    let mut body=json!({"events":events});
    if let Some(next)=next{body["nextCursor"]=json!(next);}
    Ok(body)
}

fn item_key_cmp(left_time:i64,left_position:Option<&str>,left_id:&str,right_time:i64,right_position:Option<&str>,right_id:&str)->std::cmp::Ordering{
    let ordering=match(left_position,right_position){
        (Some(left),Some(right))=>left.cmp(right),
        _=>left_time.cmp(&right_time),
    };
    ordering.then_with(||left_id.cmp(right_id))
}

fn item_cmp(left:&Item,right:&Item,_position:bool,ascending:bool)->std::cmp::Ordering{
    let ordering=item_key_cmp(
        left.occurred_at.map(|date|date.as_millisecond()).unwrap_or(0),left.position.as_deref(),&left.id,
        right.occurred_at.map(|date|date.as_millisecond()).unwrap_or(0),right.position.as_deref(),&right.id,
    );
    if ascending{ordering}else{ordering.reverse()}
}

async fn sequence(pool:&PgPool,tenant:&Tenant,id:&str,params:&Params)->Response{
    match sequence_result(pool,tenant,id,params).await{Ok(body)=>json_response(StatusCode::OK,body),Err(response)=>response}
}

async fn sequence_result(pool:&PgPool,tenant:&Tenant,id:&str,params:&Params)->DbResult<Value>{
    if first(params,"itemId").is_some()&&params.len()>1{return Err(bad_query("root","Use itemId without other sequence query parameters"));}
    if page_by_id(pool,tenant,id).await?.is_none(){return Err(error(StatusCode::NOT_FOUND,"Knowledge sequence not found"));}
    let sequence=sqlx::query("SELECT * FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
    let Some(sequence)=sequence else{return Err(error(StatusCode::NOT_FOUND,"Knowledge sequence not found"));};
    if let Some(item_id)=first(params,"itemId"){
        if item_id.is_empty()||item_id.chars().count()>256{return Err(bad_query("itemId","Expected 1 to 256 characters"));}
        let row=sqlx::query("SELECT * FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(item_id).fetch_optional(pool).await
            .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
        let Some(row)=row else{return Err(error(StatusCode::NOT_FOUND,"Knowledge item not found"));};
        if optional_date(&row,"deleted_at")?.is_some(){return Err(error(StatusCode::NOT_FOUND,"Knowledge item not found"));}
        return Ok(json!({"items":[item_json(&row)?],"nextCursor":null}));
    }
    let position=string(&sequence,"order_by")?=="position";
    let since=timestamp_param(params,"since")?;
    let until=timestamp_param(params,"until")?;
    if position&&(since.is_some()||until.is_some()){return Err(error(StatusCode::BAD_REQUEST,"A position sequence has no date range; leave out since and until."));}
    let cursor=first(params,"cursor").filter(|value|!value.is_empty()).map(|value|decode_sequence_cursor(value,position).map_err(|_|error(StatusCode::BAD_REQUEST,"Invalid sequence cursor"))).transpose()?;
    let order=match first(params,"order"){
        None=>if position{"asc"}else{"desc"},Some("asc")=>"asc",Some("desc")=>"desc",Some(_)=>return Err(bad_query("order","Invalid enum value")),
    };
    let include_deleted=match first(params,"includeDeleted"){None|Some("true")=>true,Some("false")=>false,Some(_)=>return Err(bad_query("includeDeleted","Invalid enum value"))};
    let untyped=match first(params,"untyped"){None|Some("false")=>false,Some("true")=>true,Some(_)=>return Err(bad_query("untyped","Invalid enum value"))};
    let types=params.get("type").cloned();
    let filter=sequence_type_filter(types.as_deref(),untyped).map_err(|cause|bad_query("type",&cause.0))?;
    let size=limit(params,"limit",if first(params,"q").is_some(){20}else{50})?;
    let rows=sqlx::query("SELECT * FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 ORDER BY id LIMIT 5000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
    let mut items=rows.iter().map(item).collect::<DbResult<Vec<_>>>()?;
    items.retain(|item|{
        (include_deleted||item.deleted_at.is_none())&&
        since.is_none_or(|since|item.occurred_at.is_some_and(|date|date>=since))&&
        until.is_none_or(|until|item.occurred_at.is_some_and(|date|date<until))&&
        sequence_type_matches(filter.as_ref(),item.item_type.as_deref())
    });
    if let Some(query)=first(params,"q"){
        if query.is_empty()||query.chars().count()>200{return Err(bad_query("q","Expected 1 to 200 characters"));}
        let words=search_words(query).map_err(|cause|error(StatusCode::BAD_REQUEST,cause.0))?;
        let mut matched=Vec::new();
        for item in items{
            if item.deleted_at.is_some(){continue;}
            let text=sequence_item_search_text(item.title.as_deref(),item.body.as_deref(),&item.links,item.properties.as_ref());
            let terms=words.iter().filter(|word|text.contains(word.as_str())).count();
            if terms>0{matched.push((terms,item));}
        }
        matched.sort_by(|left,right|{
            let left_time=if position{i64::MIN}else{left.1.occurred_at.map(|date|date.as_millisecond()).unwrap_or(i64::MIN)};
            let right_time=if position{i64::MIN}else{right.1.occurred_at.map(|date|date.as_millisecond()).unwrap_or(i64::MIN)};
            right.0.cmp(&left.0).then_with(||right_time.cmp(&left_time))
                .then_with(||compare_positions(left.1.position.as_deref(),right.1.position.as_deref()))
                .then_with(||left.1.id.cmp(&right.1.id))
        });
        let items=matched.into_iter().take(size).map(|entry|entry.1.json).collect::<Vec<_>>();
        return Ok(json!({"items":items,"nextCursor":null}));
    }
    let ascending=order=="asc";
    items.sort_by(|left,right|item_cmp(left,right,position,ascending));
    if let Some(cursor)=cursor{
        items.retain(|item|{
            let ordering=match &cursor{
                SequenceCursor::Timeline{occurred_at,id:cursor_id}=>item_key_cmp(item.occurred_at.map(|date|date.as_millisecond()).unwrap_or(0),item.position.as_deref(),&item.id,*occurred_at,None,cursor_id),
                SequenceCursor::Position{position:cursor_position,id:cursor_id}=>item_key_cmp(item.occurred_at.map(|date|date.as_millisecond()).unwrap_or(0),item.position.as_deref(),&item.id,0,Some(cursor_position),cursor_id),
            };
            if ascending{ordering==std::cmp::Ordering::Greater}else{ordering==std::cmp::Ordering::Less}
        });
    }
    let next=if items.len()>size{items.get(size-1).map(|item|encode_sequence_cursor(item.occurred_at,item.position.as_deref(),&item.id))}else{None};
    let items=items.into_iter().take(size).map(|item|item.json).collect::<Vec<_>>();
    Ok(json!({"items":items,"nextCursor":next}))
}

#[derive(Clone,Debug,PartialEq,Eq,PartialOrd,Ord,Hash)]
struct LinkEnd{page_id:String,item_id:Option<String>}

fn end_cmp(left:&LinkEnd,right:&LinkEnd)->std::cmp::Ordering{
    left.page_id.cmp(&right.page_id).then_with(||compare_positions(left.item_id.as_deref(),right.item_id.as_deref()))
}

fn end_json(end:&LinkEnd)->Value{json!({"pageId":end.page_id,"itemId":end.item_id})}

#[derive(Clone)]
struct ItemEdge{from:LinkEnd,to:LinkEnd,count:i32}

async fn item_links(pool:&PgPool,tenant:&Tenant,id:&str,params:&Params)->Response{
    match item_links_result(pool,tenant,id,params).await{Ok(body)=>json_response(StatusCode::OK,body),Err(response)=>response}
}

async fn item_links_result(pool:&PgPool,tenant:&Tenant,id:&str,params:&Params)->DbResult<Value>{
    let requested=identifiers(params,"itemId",20)?;
    let mut ids=Vec::new();let mut seen=HashSet::new();
    for item in requested{if seen.insert(item.clone()){ids.push(item);}}
    let total_limit=limit(params,"limit",100)?;
    let share=(total_limit/ids.len()).max(1);
    if page_by_id(pool,tenant,id).await?.is_none(){return Err(error(StatusCode::NOT_FOUND,"Knowledge sequence not found"));}
    let sequence=sqlx::query("SELECT 1 FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
    if sequence.is_none(){return Err(error(StatusCode::NOT_FOUND,"Knowledge sequence not found"));}
    let item_rows=sqlx::query("SELECT * FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=ANY($5) AND deleted_at IS NULL ORDER BY id LIMIT 20")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(&ids).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
    let live_items:HashSet<String>=item_rows.iter().map(|row|string(row,"id")).collect::<DbResult<_>>()?;
    let pages=all_pages(pool,tenant).await?;
    let live_pages:HashMap<String,Page>=pages.into_iter().map(|page|(page.id.clone(),page)).collect();
    let links=all_links(pool,tenant).await?;
    let requested_set:HashSet<String>=ids.iter().cloned().collect();
    let mut response_items=Vec::new();let mut other_pages=HashSet::new();let mut end_items=Vec::new();let mut end_seen=HashSet::new();
    for item_id in ids{
        if !live_items.contains(&item_id){continue;}
        let target=LinkEnd{page_id:id.to_owned(),item_id:Some(item_id.clone())};
        let mut incoming:Vec<ItemEdge>=Vec::new();let mut outgoing:Vec<ItemEdge>=Vec::new();
        for link in &links{
            let Some(link_target)=&link.target_page else{continue;};
            if !live_pages.contains_key(&link.source_page)||!live_pages.contains_key(link_target){continue;}
            let from=LinkEnd{page_id:link.source_page.clone(),item_id:link.source_item.clone()};
            let to=LinkEnd{page_id:link_target.clone(),item_id:link.target_item.clone()};
            let is_in=to==target;let is_out=from==target;
            if !is_in&&!is_out{continue;}
            if from.page_id==id&&from.item_id.as_ref().is_some_and(|item|requested_set.contains(item))&&from!=target{continue;}
            if to.page_id==id&&to.item_id.as_ref().is_some_and(|item|requested_set.contains(item))&&to!=target{continue;}
            let list=if is_in{&mut incoming}else{&mut outgoing};
            if let Some(existing)=list.iter_mut().find(|edge|edge.from==from&&edge.to==to){existing.count+=link.count;}else{list.push(ItemEdge{from:from.clone(),to:to.clone(),count:link.count});}
        }
        let mut direction=|mut edges:Vec<ItemEdge>,incoming:bool|{
            edges.sort_by(|left,right|if incoming{end_cmp(&left.from,&right.from)}else{end_cmp(&left.to,&right.to)});
            let more=edges.len()>share;edges.truncate(share);
            for edge in &edges {
                let other=if incoming{&edge.from}else{&edge.to};
                if other.page_id!=id{other_pages.insert(other.page_id.clone());}
                if let Some(end_item)=other.item_id.clone(){
                    let key=(other.page_id.clone(),end_item.clone());
                    if end_seen.insert(key.clone()){end_items.push(key);}
                }
            }
            json!({"edges":edges.iter().map(|edge|json!({"from":end_json(&edge.from),"to":end_json(&edge.to),"count":edge.count})).collect::<Vec<_>>(),"more":more})
        };
        response_items.push(json!({"itemId":item_id,"in":direction(incoming,true),"out":direction(outgoing,false)}));
    }
    let mut page_values=Vec::new();
    for page_id in other_pages{if let Some(page)=live_pages.get(&page_id){page_values.push(labelled_page(pool,tenant,page).await?);}}
    page_values.sort_by(|left,right|left["id"].as_str().cmp(&right["id"].as_str()));
    let end_items=if end_items.len()>40{end_items[..40].to_vec()}else{end_items};
    let mut titles=Vec::new();
    for(page_id,item_id)in end_items{
        let row=sqlx::query("SELECT title,type FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5 AND deleted_at IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page_id).bind(&item_id).fetch_optional(pool).await
            .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
        if let Some(row)=row{if live_pages.contains_key(&page_id){titles.push(json!({"pageId":page_id,"itemId":item_id,"title":optional_string(&row,"title")?,"type":optional_string(&row,"type")?}));}}
    }
    Ok(json!({"items":response_items,"pages":page_values,"endItems":titles}))
}

struct EventState{
    tenant:Tenant,
    started:Instant,
    last_keepalive:Instant,
    maximum_sequence:Option<i64>,
    pending:VecDeque<PgRow>,
    finished:bool,
}

async fn visible_change(pool:&PgPool,state:&EventState,row:&PgRow)->DbResult<Option<Value>>{
    let page_id=optional_string(row,"page_id")?;
    let scope_id=optional_string(row,"scope_id")?;
    let from_scope_id=optional_string(row,"from_scope_id")?;
    let ids=[page_id.as_ref(),scope_id.as_ref(),from_scope_id.as_ref()].into_iter().flatten().collect::<Vec<_>>();
    if ids.is_empty(){return Ok(None);}
    let mut readable=HashSet::new();
    for id in ids{
        let found=page_by_id(pool,&state.tenant,id).await?;
        if found.is_some(){readable.insert(id.clone());}
    }
    if readable.is_empty(){return Ok(None);}
    let mut body=json!({"kind":string(row,"kind")?,"op":string(row,"op")?,"at":date(required_date(row,"at")?)});
    if page_id.as_ref().is_some_and(|id|readable.contains(id)){body["pageId"]=json!(page_id);}
    if scope_id.as_ref().is_some_and(|id|readable.contains(id)){body["scopeId"]=json!(scope_id);}
    Ok(Some(body))
}

async fn next_event(pool:&PgPool,mut state:EventState)->Option<(Event,EventState)>{
    loop{
        if state.finished{return None;}
        if state.started.elapsed()>=Duration::from_secs(300){
            state.finished=true;
            return Some((Event::default().data("[DONE]"),state));
        }
        if state.pending.is_empty(){
            let query=match state.maximum_sequence{
                Some(sequence)=>sqlx::query("SELECT * FROM scarlett_knowledge_changes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND seq>$4 ORDER BY seq ASC LIMIT 100")
                    .bind(&state.tenant.org).bind(&state.tenant.project).bind(&state.tenant.key).bind(sequence).fetch_all(pool).await,
                None=>sqlx::query("SELECT * FROM scarlett_knowledge_changes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND false")
                    .bind(&state.tenant.org).bind(&state.tenant.project).bind(&state.tenant.key).fetch_all(pool).await,
            };
            match query{
                Ok(rows)=>state.pending=rows.into(),
                Err(cause)=>{
                    tracing::warn!(%cause,"Knowledge stream failed");
                    state.finished=true;
                    return Some((Event::default().event("error").data(json!({"message":"Knowledge event stream failed","retry":true}).to_string()),state));
                }
            }
        }
        if let Some(row)=state.pending.pop_front(){
            if let Ok(sequence)=row.try_get::<i64,_>("seq"){state.maximum_sequence=Some(sequence);}
            match visible_change(pool,&state,&row).await{
                Ok(Some(body))=>return Some((Event::default().data(body.to_string()),state)),
                Ok(None)=>{},
                Err(_)=>{tracing::warn!("Knowledge change could not be decoded");}
            }
            continue;
        }
        if state.last_keepalive.elapsed()>=Duration::from_secs(25){
            state.last_keepalive=Instant::now();
            return Some((Event::default().comment("keepalive"),state));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn events(pool:&PgPool,tenant:Tenant)->Response{
    let maximum=sqlx::query("SELECT COALESCE(MAX(seq),0) AS seq FROM scarlett_knowledge_changes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_one(pool).await;
    let maximum_sequence=match maximum{
        Ok(row)=>match row.try_get::<i64,_>("seq"){Ok(sequence)=>sequence,Err(cause)=>return internal("Error opening Knowledge events",cause)},
        Err(cause)=>return internal("Error opening Knowledge events",cause),
    };
    let state=EventState{tenant,started:Instant::now(),last_keepalive:Instant::now(),maximum_sequence:Some(maximum_sequence),pending:VecDeque::new(),finished:false};
    let connected=futures_util::stream::once(async{Ok::<_,Infallible>(Event::default().comment("connected"))});
    let stream=connected.chain(futures_util::stream::unfold((pool.clone(),state),|(pool,state)|async move{
        next_event(&pool,state).await.map(|(event,state)|(Ok::<_,Infallible>(event),(pool,state)))
    }));
    Sse::new(stream).into_response()
}

fn decode_path(value:&str)->Option<String>{
    crate::factory_spa::percent_decode(value).map(|value|value.into_owned())
}

async fn instance_exists(pool:&PgPool,tenant:&Tenant)->DbResult<bool>{
    let row=sqlx::query("SELECT 1 FROM scarlett_knowledge_instances WHERE org_id=$1 AND project_id=$2 AND knowledge_key=$3")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_optional(pool).await
        .map_err(|cause|internal("Error resolving Knowledge instance",cause))?;
    Ok(row.is_some())
}

async fn request_tenant(storage:&ProjectReads,request:&Request)->Result<(String,String),Response>{
    let auth=super::factory_request_auth::resolve_request_auth(request)
        .map_err(|_|error(StatusCode::UNAUTHORIZED,"Unauthorized"))?;
    let mut values=request.headers().get_all("x-scarlett-project").iter();
    let requested=values.next();
    if values.next().is_some(){
        return Err(error(StatusCode::BAD_REQUEST,"X-Scarlett-Project must be sent at most once"));
    }
    let project=match requested{
        Some(value)=>value.to_str().ok().and_then(|value|uuid::Uuid::parse_str(value).ok())
            .ok_or_else(||error(StatusCode::NOT_FOUND,"Project not found"))?,
        None=>return Err(error(StatusCode::BAD_REQUEST,"Project is required: send the X-Scarlett-Project header.")),
    };
    let exists=sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id=$1 AND id=$2)")
        .bind(&auth.org_id).bind(project).fetch_one(&storage.pool).await
        .map_err(|cause|internal("Project lookup failed",cause))?;
    if !exists{return Err(error(StatusCode::NOT_FOUND,"Project not found"));}
    Ok((auth.org_id,project.to_string()))
}

pub(crate) async fn handle(Extension(storage):Extension<ProjectReads>,request:Request)->Response{
    let method=request.method().clone();
    if method!=Method::GET{return error(StatusCode::METHOD_NOT_ALLOWED,"Method not allowed");}
    let path=request.uri().path().trim_start_matches("/api/knowledge").trim_matches('/');
    let params=query_params(request.uri());
    let(org,project)=match request_tenant(&storage,&request).await{Ok(tenant)=>tenant,Err(response)=>return response};
    if path.is_empty(){return list_instances(&storage.pool,&org,&project).await;}
    let segments=path.split('/').collect::<Vec<_>>();
    let Some(key)=segments.first().and_then(|value|decode_path(value))else{return error(StatusCode::NOT_FOUND,"Knowledge endpoint not found");};
    if key.is_empty()||key.chars().count()>512{return error(StatusCode::BAD_REQUEST,"Invalid Knowledge key");}
    let tenant=Tenant{org,project,key:key.clone()};
    match instance_exists(&storage.pool,&tenant).await{
        Ok(true)=>{},
        Ok(false)=>return error(StatusCode::NOT_FOUND,format!("Knowledge {key} not found")),
        Err(response)=>return response,
    }
    match segments.as_slice(){
        [_]=>error(StatusCode::NOT_FOUND,"Knowledge endpoint not found"),
        [_,"tree"]=>tree(&storage.pool,&tenant,&params).await,
        [_,"link-counts"]=>link_counts(&storage.pool,&tenant,&params).await,
        [_,"graph"]=>graph(&storage.pool,&tenant,&params).await,
        [_,"search"]=>search(&storage.pool,&tenant,&params).await,
        [_,"activity"]=>activity(&storage.pool,&tenant,&params).await,
        [_,"events"]=>events(&storage.pool,tenant).await,
        [_, "pages",reference]=>{
            let Some(reference)=decode_path(reference)else{return error(StatusCode::BAD_REQUEST,"Invalid page reference");};
            if reference.is_empty()||reference.chars().count()>2048{return error(StatusCode::BAD_REQUEST,"Invalid page reference");}
            page_view(&storage.pool,&tenant,&reference,&params).await
        }
        [_, "pages",reference,"links"]=>{
            let Some(reference)=decode_path(reference)else{return error(StatusCode::BAD_REQUEST,"Invalid page reference");};
            match resolve_page(&storage.pool,&tenant,&reference).await{
                Ok(Some(page))=>page_links(&storage.pool,&tenant,&page.id,&params).await,
                Ok(None)=>error(StatusCode::NOT_FOUND,"Knowledge page not found"),
                Err(response)=>response,
            }
        }
        [_, "pages",reference,"sequence"]=>{
            let Some(reference)=decode_path(reference)else{return error(StatusCode::BAD_REQUEST,"Invalid page reference");};
            match resolve_page(&storage.pool,&tenant,&reference).await{
                Ok(Some(page))=>sequence(&storage.pool,&tenant,&page.id,&params).await,
                Ok(None)=>error(StatusCode::NOT_FOUND,"Knowledge sequence not found"),
                Err(response)=>response,
            }
        }
        [_, "pages",reference,"item-links"]=>{
            let Some(reference)=decode_path(reference)else{return error(StatusCode::BAD_REQUEST,"Invalid page reference");};
            match resolve_page(&storage.pool,&tenant,&reference).await{
                Ok(Some(page))=>item_links(&storage.pool,&tenant,&page.id,&params).await,
                Ok(None)=>error(StatusCode::NOT_FOUND,"Knowledge sequence not found"),
                Err(response)=>response,
            }
        }
        _=>error(StatusCode::NOT_FOUND,"Knowledge endpoint not found"),
    }
}
