use super::common::*;
use axum::{http::StatusCode, response::Response};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) async fn declarations(pool: &PgPool, tenant: &Tenant) -> DbResult<Vec<(String, Value)>> {
    let rows = sqlx::query("SELECT declaration_key,config FROM scarlett_knowledge_scope_declarations WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 ORDER BY declaration_key LIMIT 1000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge declarations", cause))?;
    rows.iter()
        .map(|row| Ok((string(row, "declaration_key")?, json_column(row, "config")?)))
        .collect()
}

pub(super) fn decode_component(value: &str) -> String {
    let mut bytes = Vec::new();
    let raw = value.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'%' && index + 2 < raw.len() {
            if let (Ok(high), Ok(low)) = (
                char::from(raw[index + 1]).to_digit(16).ok_or(()),
                char::from(raw[index + 2]).to_digit(16).ok_or(()),
            ) {
                bytes.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        bytes.push(raw[index]);
        index += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(super) fn declaration_match<'a>(
    declarations: &'a [(String, Value)],
    address: &str,
) -> Option<(&'a str, &'a Value, HashMap<String, String>, bool)> {
    let mut best: Option<(usize, &str, &Value, HashMap<String, String>, bool)> = None;
    for (key, config) in declarations {
        let concrete = key == address;
        let mut params = HashMap::new();
        let matched = if concrete {
            true
        } else {
            let pattern: Vec<&str> = key.split(':').collect();
            let actual: Vec<&str> = address.split(':').collect();
            if pattern.len() != actual.len() {
                continue;
            }
            let mut valid = true;
            for (pattern, actual) in pattern.iter().zip(actual.iter()) {
                if let Some(name) = pattern.strip_prefix('$') {
                    if actual.is_empty() {
                        valid = false;
                        break;
                    }
                    let decoded = decode_component(actual);
                    params.insert(name.to_owned(), decoded);
                } else if pattern != actual {
                    valid = false;
                    break;
                }
            }
            valid
        };
        if !matched {
            continue;
        }
        let specificity = if concrete { usize::MAX } else { key.len() };
        if best
            .as_ref()
            .is_none_or(|(current, ..)| specificity > *current)
        {
            best = Some((specificity, key, config, params, concrete));
        }
    }
    best.map(|(_, key, config, params, concrete)| (key, config, params, concrete))
}

pub(super) fn substitute_label(label: &str, params: &HashMap<String, String>) -> String {
    let mut output = String::new();
    let mut rest = label;
    while let Some(start) = rest.find('$') {
        output.push_str(&rest[..start]);
        let token = &rest[start + 1..];
        let length = token
            .char_indices()
            .take_while(|(index, character)| {
                if *index == 0 {
                    character.is_ascii_alphabetic() || *character == '_'
                } else {
                    character.is_ascii_alphanumeric() || *character == '_'
                }
            })
            .map(|(index, character)| index + character.len_utf8())
            .last()
            .unwrap_or(0);
        if length == 0 {
            output.push('$');
            rest = token;
            continue;
        }
        let name = &token[..length];
        output.push_str(
            params
                .get(name)
                .map(String::as_str)
                .unwrap_or(&rest[start..start + length + 1]),
        );
        rest = &token[length..];
    }
    output.push_str(rest);
    output
}

pub(super) async fn display_label(
    pool: &PgPool,
    tenant: &Tenant,
    page: &Page,
) -> DbResult<Option<String>> {
    if !page.is_scope {
        return Ok(None);
    }
    let Some(address) = &page.address else {
        return Ok(None);
    };
    let declarations = declarations(pool, tenant).await?;
    let Some((_, config, params, _)) = declaration_match(&declarations, address) else {
        return Ok(None);
    };
    Ok(config
        .get("displayLabel")
        .and_then(Value::as_str)
        .map(|label| substitute_label(label, &params)))
}

pub(super) async fn labelled_page(pool: &PgPool, tenant: &Tenant, page: &Page) -> DbResult<Value> {
    Ok(page_value_with_label(
        page.json.clone(),
        display_label(pool, tenant, page).await?,
    ))
}

pub(super) async fn sequence_summary(
    pool: &PgPool,
    tenant: &Tenant,
    page: &Page,
) -> DbResult<Option<Value>> {
    if page.is_scope {
        return Ok(None);
    }
    let row = sqlx::query("SELECT order_by,(SELECT count(*) FROM scarlett_knowledge_sequence_items i WHERE i.org_id=s.org_id AND i.project_id=s.project_id AND i.instance_key=s.instance_key AND i.sequence_id=s.page_id AND i.deleted_at IS NULL) AS item_count FROM scarlett_knowledge_sequences s WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge sequence", cause))?;
    row.as_ref().map(|row| Ok(json!({"orderBy":string(row,"order_by")?,"itemCount":row.try_get::<i64,_>("item_count").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?}))).transpose()
}

pub(super) async fn tree(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match tree_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn tree_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
) -> DbResult<Value> {
    let parent = id_param(params, "parentId")?;
    let size = limit(params, "limit", 100)?;
    let after = cursor::<(bool, String, String)>(params, "cursor")?;
    if let Some(parent) = parent {
        if page_by_id(pool, tenant, parent).await?.is_none() {
            return Ok(json!({"pages":[],"truncated":false}));
        }
    }
    let (kind, position, id) = after.map_or((None, None, None), |(kind, position, id)| (Some(kind), Some(position), Some(id)));
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id IS NOT DISTINCT FROM $4::text AND ($4 IS NOT NULL OR is_scope) AND deleted_at IS NULL AND merged_into IS NULL AND ($5::boolean IS NULL OR (NOT is_scope,position,id)>($5,$6,$7)) ORDER BY NOT is_scope,position,id LIMIT $8")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(parent)
        .bind(kind).bind(position).bind(id).bind(sql_index(size + 1)?).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
    let truncated = rows.len() > size;
    let next = if truncated {
        let row = &rows[size - 1];
        let is_scope: bool = row.try_get("is_scope").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        Some(json!([!is_scope, string(row, "position")?, string(row, "id")?]).to_string())
    } else { None };
    let mut pages = Vec::new();
    for row in rows.iter().take(size) {
        let page = page(row)?;
        let mut value = labelled_page(pool, tenant, &page).await?;
        let count = sqlx::query("SELECT count(*) AS count FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).fetch_one(pool).await
            .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        value["childCount"] = json!(
            count
                .try_get::<i64, _>("count")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        );

        if parent.is_some() {
            if let Some(sequence) = sequence_summary(pool, tenant, &page).await? {
                value["sequence"] = sequence;
            }
        }
        pages.push(value);
    }
    let mut body = json!({"pages":pages,"truncated":truncated});
    if let Some(next) = next {
        body["nextCursor"] = json!(next);
    }
    Ok(body)
}

pub(super) async fn resolve_page(
    pool: &PgPool,
    tenant: &Tenant,
    reference: &str,
) -> DbResult<Option<Page>> {
    if let Some(page) = page_by_id(pool, tenant, reference).await? {
        return Ok(Some(page));
    }
    if !reference.contains(':') {
        return Ok(None);
    }
    let (address, path) = reference
        .split_once('#')
        .map_or((reference, None), |(address, path)| (address, Some(path)));
    let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND address=$4 AND is_scope AND deleted_at IS NULL AND merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(address).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let scope = page(&row)?;
    let Some(path) = path else {
        return Ok(Some(scope));
    };
    let mut current = scope;
    for key in path.split('/') {
        if key.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND key=$5 AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&current.id).bind(key).fetch_optional(pool).await
            .map_err(|cause| internal("Error reading Knowledge page", cause))?;
        let Some(row) = row else {
            return Ok(None);
        };
        current = page(&row)?;
    }
    Ok(Some(current))
}

pub(super) async fn page_view(
    pool: &PgPool,
    tenant: &Tenant,
    reference: &str,
    params: &Params,
) -> Response {
    match page_view_result(pool, tenant, reference, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn page_view_result(
    pool: &PgPool,
    tenant: &Tenant,
    reference: &str,
    params: &Params,
) -> DbResult<Value> {
    let size = limit(params, "noteLimit", 50)?;
    let (time, after_id) = time_cursor(params, "noteCursor")?;
    let Some(page) = resolve_page(pool, tenant, reference).await? else {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
    };
    let id = page.id.as_str();
    let note_rows = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4 AND deleted_at IS NULL AND ($6::timestamptz IS NULL OR (created_at,id)>($6,$7)) ORDER BY created_at,id LIMIT $5")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .bind(sql_index(size + 1)?).bind(time).bind(after_id).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let next = (note_rows.len() > size).then(|| row_time_cursor(&note_rows[size - 1])).transpose()?;
    let notes = note_rows
        .iter()
        .take(size)
        .map(note)
        .collect::<DbResult<Vec<_>>>()?;
    let mentioned_rows = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id<>$4 AND $4=ANY(mentions) AND deleted_at IS NULL ORDER BY created_at DESC,id DESC LIMIT 50")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let mentioned = mentioned_rows
        .iter()
        .map(note)
        .collect::<DbResult<Vec<_>>>()?;
    let pin = sqlx::query("SELECT * FROM scarlett_knowledge_pins WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4 AND kind='page' ORDER BY created_at DESC,id DESC LIMIT 1")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let pin = pin.as_ref().map(pin_json).transpose()?;
    let mut ancestors = Vec::new();
    let mut parent = page.parent_id.clone();
    let mut seen = HashSet::from([id.to_owned()]);
    while let Some(parent_id) = parent {
        if !seen.insert(parent_id.clone()) || seen.len() > 1000 {
            break;
        }
        let Some(row) = page_by_id(pool, tenant, &parent_id).await? else {
            break;
        };
        parent = row.parent_id.clone();
        ancestors.push(labelled_page(pool, tenant, &row).await?);
    }
    ancestors.reverse();
    let excluded: HashSet<String> = std::iter::once(id.to_owned())
        .chain(
            ancestors
                .iter()
                .filter_map(|page| page["id"].as_str().map(str::to_owned)),
        )
        .collect();
    let mut related_ids = HashSet::from([page.scope_id.clone()]);
    for note in notes.iter().chain(mentioned.iter()) {
        related_ids.insert(note.page_id.clone());
        related_ids.extend(note.mentions.iter().cloned());
        related_ids.extend(note.stamps.iter().cloned());
    }
    related_ids.retain(|related| !excluded.contains(related));
    let mut related = Vec::new();
    for related_id in related_ids {
        if let Some(page) = page_by_id(pool, tenant, &related_id).await? {
            related.push(labelled_page(pool, tenant, &page).await?);
        }
    }
    let sequence = sqlx::query("SELECT * FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let mut body = json!({
        "page":labelled_page(pool,tenant,&page).await?,"ancestors":ancestors,
        "notes":notes.iter().map(|note|note.json.clone()).collect::<Vec<_>>(),"pin":pin,
        "related":related,"mentionedBy":mentioned.iter().map(|note|note.json.clone()).collect::<Vec<_>>()
    });
    if let Some(next) = next {
        body["notesNextCursor"] = json!(next);
    }
    if let Some(sequence) = sequence.as_ref() {
        body["sequence"] = sequence_json(sequence)?;
    }
    Ok(body)
}

pub(super) async fn link_counts(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match link_counts_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn link_counts_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
) -> DbResult<Value> {
    let requested = identifiers(params, "pageId", 200)?;
    let size = if first(params, "limit").is_some() { limit(params, "limit", 100)? } else { 200 };
    let after = cursor::<String>(params, "cursor")?;
    let mut ids = requested
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    ids.sort();
    if let Some(after) = after {
        ids.retain(|id| id > &after);
    }
    let next = (ids.len() > size).then(|| json!(ids[size - 1]).to_string());
    ids.truncate(size);
    let rows = sqlx::query(
        "WITH live AS (SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL AND merged_into IS NULL), edges AS (SELECT l.source_page_id AS from_id,l.to_page_id AS to_id FROM scarlett_knowledge_links l WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3 AND l.to_page_id IS NOT NULL AND l.source_page_id<>l.to_page_id AND EXISTS(SELECT 1 FROM live s WHERE s.id=l.source_page_id) AND EXISTS(SELECT 1 FROM live t WHERE t.id=l.to_page_id) UNION ALL SELECT n.page_id,m.mention FROM scarlett_knowledge_notes n CROSS JOIN LATERAL unnest(n.mentions) AS m(mention) WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.deleted_at IS NULL AND n.page_id<>m.mention AND EXISTS(SELECT 1 FROM live s WHERE s.id=n.page_id) AND EXISTS(SELECT 1 FROM live t WHERE t.id=m.mention)) SELECT r.id,(SELECT COUNT(DISTINCT e.from_id) FROM edges e WHERE e.to_id=r.id) AS incoming,(SELECT COUNT(DISTINCT e.to_id) FROM edges e WHERE e.from_id=r.id) AS outgoing FROM unnest($4::text[]) AS r(id)",
    )
    .bind(&tenant.org)
    .bind(&tenant.project)
    .bind(&tenant.key)
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(|cause| internal("Error counting Knowledge page links", cause))?;
    let mut counts = Map::new();
    for row in &rows {
        let incoming: i64 = row
            .try_get("incoming")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        let outgoing: i64 = row
            .try_get("outgoing")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        counts.insert(string(row, "id")?, json!({"in":incoming,"out":outgoing}));
    }
    let mut body = json!({"counts":counts});
    if let Some(next) = next {
        body["nextCursor"] = json!(next);
    }
    Ok(body)
}

pub(super) async fn page_links(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
) -> Response {
    match page_links_result(pool, tenant, id, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn page_links_result(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
) -> DbResult<Value> {
    let size = if first(params, "limit").is_some() { limit(params, "limit", 100)? } else { 200 };
    let (from, to, kind) = cursor::<(String, String, String)>(params, "cursor")?
        .map_or((None, None, None), |(from, to, kind)| (Some(from), Some(to), Some(kind)));
    let direction = first(params, "direction").unwrap_or("both");
    if !["in", "out", "both"].contains(&direction) {
        return Err(bad_query("direction", "Invalid enum value"));
    }
    if page_by_id(pool, tenant, id).await?.is_none() {
        return Ok(json!({"edges":[],"pages":[],"truncated":false}));
    }
    let rows = sqlx::query(
        "WITH live AS (SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL AND merged_into IS NULL), raw AS (SELECT l.source_page_id AS from_id,l.to_page_id AS to_id,l.kind AS kind,l.count::bigint AS count FROM scarlett_knowledge_links l WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3 AND l.to_page_id IS NOT NULL AND l.source_page_id<>l.to_page_id AND ((l.source_page_id=$4 AND $5<>'in') OR (l.to_page_id=$4 AND $5<>'out')) AND EXISTS(SELECT 1 FROM live s WHERE s.id=l.source_page_id) AND EXISTS(SELECT 1 FROM live t WHERE t.id=l.to_page_id) UNION ALL SELECT n.page_id,m.mention,'note',1::bigint FROM scarlett_knowledge_notes n CROSS JOIN LATERAL unnest(n.mentions) AS m(mention) WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.deleted_at IS NULL AND n.page_id<>m.mention AND ((n.page_id=$4 AND $5<>'in') OR (m.mention=$4 AND $5<>'out')) AND EXISTS(SELECT 1 FROM live s WHERE s.id=n.page_id) AND EXISTS(SELECT 1 FROM live t WHERE t.id=m.mention)) SELECT from_id,to_id,kind,SUM(count)::bigint AS count FROM raw WHERE ($6::text IS NULL OR (from_id,to_id,kind)>($6,$7,$8)) GROUP BY from_id,to_id,kind ORDER BY from_id,to_id,kind LIMIT $9",
    )
    .bind(&tenant.org)
    .bind(&tenant.project)
    .bind(&tenant.key)
    .bind(id)
    .bind(direction).bind(from).bind(to).bind(kind).bind(sql_index(size + 1)?)
    .fetch_all(pool)
    .await
    .map_err(|cause| internal("Error reading Knowledge page links", cause))?;
    let truncated = rows.len() > size;
    let mut edges = Vec::new();
    let mut other = HashSet::new();
    for row in rows.iter().take(size) {
        let from = string(row, "from_id")?;
        let to = string(row, "to_id")?;
        let kind = string(row, "kind")?;
        let count: i64 = row
            .try_get("count")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        if from != id {
            other.insert(from.clone());
        }
        if to != id {
            other.insert(to.clone());
        }
        edges.push(json!({"fromPageId":from,"toPageId":to,"kind":kind,"count":count}));
    }
    let other_ids = other.into_iter().collect::<Vec<_>>();
    let mut other_pages = Vec::new();
    if !other_ids.is_empty() {
        let page_rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=ANY($4) AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org)
            .bind(&tenant.project)
            .bind(&tenant.key)
            .bind(&other_ids)
            .fetch_all(pool)
            .await
            .map_err(|cause| internal("Error reading Knowledge page links", cause))?;
        for row in &page_rows {
            let page = page(row)?;
            other_pages.push(labelled_page(pool, tenant, &page).await?);
        }
    }
    other_pages.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    let mut body = json!({"edges":edges,"pages":other_pages,"truncated":truncated});
    if truncated {
        let row = &rows[size - 1];
        body["nextCursor"] = json!(json!([string(row, "from_id")?, string(row, "to_id")?, string(row, "kind")?]).to_string());
    }
    Ok(body)
}

pub(super) async fn graph(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match graph_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

const GRAPH_NOTE_LIMIT: usize = 5_000;
const GRAPH_OUTSIDE_LIMIT: usize = 50;

async fn pages_by_ids(
    pool: &PgPool,
    tenant: &Tenant,
    ids: &[String],
) -> DbResult<HashMap<String, Page>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=ANY($4) AND deleted_at IS NULL AND merged_into IS NULL ORDER BY id")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(ids)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge graph", cause))?;
    let mut pages = HashMap::new();
    for row in &rows {
        let page = page(row)?;
        pages.insert(page.id.clone(), page);
    }
    Ok(pages)
}

async fn pages_by_address(
    pool: &PgPool,
    tenant: &Tenant,
    addresses: &[String],
) -> DbResult<HashMap<String, Page>> {
    if addresses.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND address=ANY($4) AND deleted_at IS NULL AND merged_into IS NULL ORDER BY id")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(addresses)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge scope access", cause))?;
    let mut pages = HashMap::new();
    for row in &rows {
        let page = page(row)?;
        if let Some(address) = &page.address {
            pages.entry(address.clone()).or_insert(page);
        }
    }
    Ok(pages)
}

async fn graph_roots(pool: &PgPool, tenant: &Tenant, maximum: usize) -> DbResult<Vec<String>> {
    let rows = sqlx::query("SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND is_scope AND parent_id IS NULL AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position,id LIMIT $4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key)
        .bind(sql_index(maximum.saturating_add(1))?)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge graph", cause))?;
    rows.iter().map(|row| string(row, "id")).collect()
}

async fn graph_children(
    pool: &PgPool,
    tenant: &Tenant,
    parents: &[String],
    excluded: &[String],
    capacity: usize,
) -> DbResult<(Vec<(String, String)>, bool)> {
    if parents.is_empty() {
        return Ok((Vec::new(), false));
    }
    let mut sql = QueryBuilder::<Postgres>::new(
        "SELECT c.id,c.parent_id FROM scarlett_knowledge_pages c WHERE c.org_id=",
    );
    sql.push_bind(&tenant.org);
    sql.push(" AND c.project_id=");
    sql.push_bind(&tenant.project);
    sql.push(" AND c.instance_key=");
    sql.push_bind(&tenant.key);
    sql.push(" AND c.parent_id=ANY(");
    sql.push_bind(parents);
    sql.push(") AND c.deleted_at IS NULL AND c.merged_into IS NULL AND (NOT c.is_scope OR EXISTS (SELECT 1 FROM scarlett_knowledge_pages p WHERE p.org_id=c.org_id AND p.project_id=c.project_id AND p.instance_key=c.instance_key AND p.id=c.parent_id AND p.is_scope)) AND c.id<>ALL(");
    sql.push_bind(excluded);
    sql.push(") ORDER BY array_position(");
    sql.push_bind(parents);
    sql.push(",c.parent_id),c.is_scope DESC,c.position,c.id LIMIT ");
    sql.push_bind(sql_index(capacity.saturating_add(1))?);
    let rows = sql
        .build()
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error reading Knowledge graph", cause))?;
    let more = rows.len() > capacity;
    let mut children = Vec::new();
    for row in rows.iter().take(capacity) {
        children.push((string(row, "parent_id")?, string(row, "id")?));
    }
    Ok((children, more))
}

async fn graph_notes(pool: &PgPool, tenant: &Tenant, walked: &[String]) -> DbResult<Vec<Note>> {
    if walked.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=ANY($4) AND deleted_at IS NULL ORDER BY array_position($4::text[],page_id),created_at,id LIMIT $5")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(walked)
        .bind(sql_index(GRAPH_NOTE_LIMIT.saturating_add(1))?)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge graph", cause))?;
    rows.iter().map(note).collect()
}

pub(super) async fn graph_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
) -> DbResult<Value> {
    let root = id_param(params, "rootId")?;
    let maximum = match first(params, "maxPages") {
        None if first(params, "limit").is_some() => limit(params, "limit", 100)?,
        None => 200,
        Some(raw) => match raw
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=500).contains(value))
        {
            Some(value) => value,
            None => return Err(bad_query("maxPages", "Expected an integer from 1 to 500")),
        },
    };
    let (mut level, mut truncated) = if let Some(root) = root {
        if page_by_id(pool, tenant, root).await?.is_none() {
            return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
        }
        (vec![root.to_owned()], false)
    } else {
        let roots = graph_roots(pool, tenant, maximum).await?;
        let truncated = roots.len() > maximum;
        (roots.into_iter().take(maximum).collect(), truncated)
    };
    let mut walked: Vec<String> = Vec::new();
    let mut walked_set: HashSet<String> = HashSet::new();
    let mut edges = Vec::new();
    while !level.is_empty() {
        let capacity = maximum.saturating_sub(walked.len() + level.len());
        let mut parents = Vec::new();
        for id in &level {
            if walked.len() >= maximum {
                truncated = true;
                break;
            }
            if walked_set.insert(id.clone()) {
                parents.push(id.clone());
                walked.push(id.clone());
            }
        }
        let mut next: Vec<String> = Vec::new();
        if !parents.is_empty() {
            let (children, more) =
                graph_children(pool, tenant, &parents, &walked, capacity).await?;
            truncated |= more;
            let mut next_seen = HashSet::new();
            for (source, target) in children {
                edges.push(json!({"source":source,"target":target,"kind":"parent"}));
                if next_seen.insert(target.clone()) {
                    next.push(target);
                }
            }
        }
        level = next;
    }
    let mut notes = graph_notes(pool, tenant, &walked).await?;
    let order: HashMap<String, usize> = walked
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    notes.sort_by(|left, right| {
        let left_order = order.get(&left.page_id).copied().unwrap_or(usize::MAX);
        let right_order = order.get(&right.page_id).copied().unwrap_or(usize::MAX);
        left_order
            .cmp(&right_order)
            .then_with(|| left.created_at.cmp(&right.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    if notes.len() > GRAPH_NOTE_LIMIT {
        truncated = true;
    }
    notes.truncate(GRAPH_NOTE_LIMIT);
    let mut mention_counts: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut outside_wanted = Vec::new();
    let mut outside_seen = HashSet::new();
    for source_note in &notes {
        let mut targets = source_note.mentions.clone();
        targets.sort();
        targets.dedup();
        for target in targets {
            if target == source_note.page_id {
                continue;
            }
            *mention_counts
                .entry((source_note.page_id.clone(), target.clone()))
                .or_default() += 1;
            if !walked_set.contains(&target) && !outside_seen.contains(&target) {
                if outside_wanted.len() >= GRAPH_NOTE_LIMIT {
                    truncated = true;
                    continue;
                }
                outside_seen.insert(target.clone());
                outside_wanted.push(target);
            }
        }
    }
    let existing = pages_by_ids(pool, tenant, &outside_wanted).await?;
    let mut included = walked.clone();
    let mut outside = Vec::new();
    for id in outside_wanted {
        if !existing.contains_key(&id) {
            continue;
        }
        if outside.len() >= GRAPH_OUTSIDE_LIMIT {
            truncated = true;
            break;
        }
        outside.push(id.clone());
        included.push(id);
    }
    let pages = pages_by_ids(pool, tenant, &included).await?;
    let included_set: HashSet<String> = included.iter().cloned().collect();
    for ((source, target), count) in mention_counts {
        if included_set.contains(&source) && included_set.contains(&target) {
            edges.push(json!({"source":source,"target":target,"kind":"mention","count":count}));
        }
    }
    let mut page_values = Vec::new();
    for id in &included {
        if let Some(page) = pages.get(id) {
            let mut value = labelled_page(pool, tenant, page).await?;
            if let Some(sequence) = sequence_summary(pool, tenant, page).await? {
                value["sequence"] = sequence;
            }
            page_values.push(value);
        }
    }
    let pin_rows = sqlx::query("SELECT DISTINCT page_id FROM scarlett_knowledge_pins WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND kind='page' AND page_id=ANY($4)")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&included)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge graph", cause))?;
    let pinned_ids: HashSet<String> = pin_rows
        .iter()
        .map(|row| string(row, "page_id"))
        .collect::<DbResult<_>>()?;
    let pinned = included
        .iter()
        .filter(|id| pinned_ids.contains(*id))
        .cloned()
        .collect::<Vec<_>>();
    let (grants, denials) = scope_access(pool, tenant, &pages, &included).await?;
    let mut body = json!({"pages":page_values,"outsideIds":outside,"edges":edges,"pinnedIds":pinned,"truncated":truncated,"grants":grants});
    if !denials.is_empty() {
        body["denials"] = json!(denials);
    }
    Ok(body)
}

pub(super) fn bind_principal(principal: &str, params: &HashMap<String, String>) -> String {
    let mut output = principal.to_owned();
    for (name, value) in params {
        output = output.replace(&format!("${name}"), value);
    }
    output
}

pub(super) async fn scope_access(
    pool: &PgPool,
    tenant: &Tenant,
    pages: &HashMap<String, Page>,
    included: &[String],
) -> DbResult<(Vec<Value>, Vec<Value>)> {
    let declarations = declarations(pool, tenant).await?;
    let mut rules: Vec<(String, String, String, String)> = Vec::new();
    for id in included {
        let Some(page) = pages.get(id) else {
            continue;
        };
        if !page.is_scope {
            continue;
        }
        let Some(address) = &page.address else {
            continue;
        };
        let Some((key, config, params, _)) = declaration_match(&declarations, address) else {
            continue;
        };
        let empty = Vec::new();
        let access = config
            .get("access")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        for rule in access {
            let Some(principal) = rule.get("principal").and_then(Value::as_str) else {
                continue;
            };
            if principal == "self" {
                continue;
            }
            let principal = bind_principal(principal, &params);
            if principal == *address {
                continue;
            }
            let role = rule
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("viewer")
                .to_owned();
            rules.push((id.clone(), key.to_owned(), principal, role));
        }
    }
    let mut addresses: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for (_, _, principal, _) in &rules {
        if seen.insert(principal.clone()) {
            addresses.push(principal.clone());
        }
    }
    let principals = pages_by_address(pool, tenant, &addresses).await?;
    let mut grants = Vec::new();
    let mut denials = Vec::new();
    for (target, key, principal, role) in rules {
        let principal_page = principals.get(&principal);
        let principal_id = principal_page.map(|page| page.id.clone());
        if role == "none" {
            let mut denial = json!({"principal":principal,"target":target,"declaredOn":key});
            if let Some(principal_id) = principal_id {
                denial["principalId"] = json!(principal_id);
            }
            if let Some(label) = match principal_page {
                Some(page) => display_label(pool, tenant, page).await?,
                None => None,
            } {
                denial["principalLabel"] = json!(label);
            }
            denials.push(denial);
        } else {
            let mut grant = json!({"principal":principal,"target":target,"role":role});
            if let Some(principal_id) = principal_id {
                grant["principalId"] = json!(principal_id);
            }
            grants.push(grant);
        }
    }
    Ok((grants, denials))
}
