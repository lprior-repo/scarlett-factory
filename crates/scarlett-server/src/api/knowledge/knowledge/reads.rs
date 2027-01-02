use super::graph_access::{readable_item_page, readable_link_item, readable_page_by_id};
use super::common::*;
use axum::{http::StatusCode, response::Response};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};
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

pub(super) async fn scoped_page_value(
    pool: &PgPool,
    tenant: &Tenant,
    page: &Page,
    allowed: &[String],
) -> DbResult<Value> {
    let mut value = labelled_page(pool, tenant, page).await?;
    if let Some(parent) = &page.parent_id {
        let visible: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND scope_id=ANY($5) AND deleted_at IS NULL AND merged_into IS NULL)")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(parent).bind(allowed)
            .fetch_one(pool).await.map_err(|cause| internal("Error reading Knowledge parent", cause))?;
        if !visible {
            value["parentId"] = Value::Null;
        }
    }
    Ok(value)
}

pub(super) async fn sequence_summary(
    pool: &PgPool,
    tenant: &Tenant,
    page: &Page,
    allowed: &[String],
) -> DbResult<Option<Value>> {
    if page.is_scope {
        return Ok(None);
    }
    let row = sqlx::query(concat!("SELECT order_by,(SELECT count(*) FROM scarlett_knowledge_sequence_items i WHERE i.org_id=s.org_id AND i.project_id=s.project_id AND i.instance_key=s.instance_key AND i.sequence_id=s.page_id AND i.deleted_at IS NULL AND ", readable_item_page!("i", "$5"), ") AS item_count FROM scarlett_knowledge_sequences s WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4"))
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).bind(allowed).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge sequence", cause))?;
    row.as_ref().map(|row| Ok(json!({"orderBy":string(row,"order_by")?,"itemCount":row.try_get::<i64,_>("item_count").map_err(|cause|decode_error("Knowledge row could not be decoded",cause))?}))).transpose()
}

pub(super) async fn tree(pool: &PgPool, tenant: &Tenant, params: &Params, allowed: &[String]) -> Response {
    match tree_result(pool, tenant, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn tree_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    let parent = id_param(params, "parentId")?;
    let size = limit(params, "limit", 100)?;
    let after = cursor::<(bool, String, String)>(params, "cursor")?;

    let (kind, position, id) = after.map_or((None, None, None), |(kind, position, id)| (Some(kind), Some(position), Some(id)));
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id IS NOT DISTINCT FROM $4::text AND ($4 IS NOT NULL OR is_scope) AND deleted_at IS NULL AND merged_into IS NULL AND scope_id=ANY($9) AND ($4 IS NULL OR EXISTS (SELECT 1 FROM scarlett_knowledge_pages p WHERE p.org_id=$1 AND p.project_id=$2 AND p.instance_key=$3 AND p.id=$4 AND p.scope_id=ANY($9) AND p.deleted_at IS NULL AND p.merged_into IS NULL)) AND ($5::boolean IS NULL OR (NOT is_scope,position,id)>($5,$6,$7)) ORDER BY NOT is_scope,position,id LIMIT $8")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(parent)
        .bind(kind).bind(position).bind(id).bind(sql_index(size + 1)?).bind(allowed).fetch_all(pool).await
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
        let count = sqlx::query("SELECT count(*) AS count FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND scope_id=ANY($5) AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).bind(allowed).fetch_one(pool).await
            .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        value["childCount"] = json!(
            count
                .try_get::<i64, _>("count")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        );

        if parent.is_some() {
            if let Some(sequence) = sequence_summary(pool, tenant, &page, allowed).await? {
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
    allowed: &[String],
) -> DbResult<Option<Page>> {
    if let Some(page) = readable_page_by_id(pool, tenant, reference, allowed).await? {
        return Ok(Some(page));
    }
    if !reference.contains(':') {
        return Ok(None);
    }
    let (address, path) = reference
        .split_once('#')
        .map_or((reference, None), |(address, path)| (address, Some(path)));
    let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND address=$4 AND scope_id=ANY($5) AND is_scope AND deleted_at IS NULL AND merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(address).bind(allowed).fetch_optional(pool).await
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
        let row = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND key=$5 AND scope_id=ANY($6) AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&current.id).bind(key).bind(allowed).fetch_optional(pool).await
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
    allowed: &[String],
) -> Response {
    match page_view_result(pool, tenant, reference, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

async fn page_notes(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    allowed: &[String],
    size: usize,
    time: Option<DbTimestamp>,
    after_id: Option<String>,
    incoming: bool,
) -> DbResult<Vec<sqlx::postgres::PgRow>> {
    let mut sql = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "WITH live AS (SELECT id FROM scarlett_knowledge_pages WHERE org_id=",
    );
    sql.push_bind(&tenant.org).push(" AND project_id=").push_bind(&tenant.project)
        .push(" AND instance_key=").push_bind(&tenant.key).push(" AND scope_id=ANY(")
        .push_bind(allowed).push(") AND deleted_at IS NULL AND merged_into IS NULL) ")
        .push("SELECT n.*, ARRAY(SELECT m.id FROM unnest(n.mentions) WITH ORDINALITY m(id,ord) JOIN live ON live.id=m.id ORDER BY m.ord) AS readable_mentions, ")
        .push("ARRAY(SELECT m.id FROM unnest(n.stamp_scope_ids) WITH ORDINALITY m(id,ord) JOIN live ON live.id=m.id ORDER BY m.ord) AS readable_stamps ")
        .push("FROM scarlett_knowledge_notes n JOIN live source ON source.id=n.page_id WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.deleted_at IS NULL AND ");
    if incoming {
        sql.push("n.page_id<>").push_bind(id).push(" AND ").push_bind(id)
            .push("=ANY(n.mentions) ORDER BY n.created_at DESC,n.id DESC");
    } else {
        sql.push("n.page_id=").push_bind(id);
        if let Some(time) = time {
            sql.push(" AND (n.created_at,n.id)>(").push_bind(time).push(",").push_bind(after_id).push(")");
        }
        sql.push(" ORDER BY n.created_at,n.id");
    }
    sql.push(" LIMIT ").push_bind(sql_index(size)?);
    sql.build().fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge page notes", cause))
}

fn scoped_note(row: &sqlx::postgres::PgRow) -> DbResult<Note> {
    let mut note = note(row)?;
    note.mentions = strings(row, "readable_mentions")?;
    note.stamps = strings(row, "readable_stamps")?;
    note.json["mentions"] = json!(note.mentions);
    note.json["stampScopeIds"] = json!(note.stamps);
    Ok(note)
}

pub(super) async fn page_view_result(
    pool: &PgPool,
    tenant: &Tenant,
    reference: &str,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    let size = limit(params, "noteLimit", 50)?;
    let (time, after_id) = time_cursor(params, "noteCursor")?;
    let Some(page) = resolve_page(pool, tenant, reference, allowed).await? else {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
    };
    let id = page.id.as_str();
    let note_rows = page_notes(pool, tenant, id, allowed, size + 1, time, after_id, false).await?;
    let next = (note_rows.len() > size).then(|| row_time_cursor(&note_rows[size - 1])).transpose()?;
    let notes = note_rows.iter().take(size).map(scoped_note).collect::<DbResult<Vec<_>>>()?;
    let mentioned = page_notes(pool, tenant, id, allowed, 50, None, None, true).await?
        .iter().map(scoped_note).collect::<DbResult<Vec<_>>>()?;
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
        let Some(row) = readable_page_by_id(pool, tenant, &parent_id, allowed).await? else {
            break;
        };
        parent = row.parent_id.clone();
        ancestors.push(scoped_page_value(pool, tenant, &row, allowed).await?);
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
        if let Some(page) = readable_page_by_id(pool, tenant, &related_id, allowed).await? {
            related.push(scoped_page_value(pool, tenant, &page, allowed).await?);
        }
    }
    let sequence = sqlx::query("SELECT * FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let mut body = json!({
        "page":scoped_page_value(pool,tenant,&page,allowed).await?,"ancestors":ancestors,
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

pub(super) async fn link_counts(pool: &PgPool, tenant: &Tenant, params: &Params, allowed: &[String]) -> Response {
    match link_counts_result(pool, tenant, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn link_counts_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    let requested = identifiers(params, "pageId", 200)?;
    let size = if first(params, "limit").is_some() { limit(params, "limit", 100)? } else { 200 };
    let after = cursor::<String>(params, "cursor")?;
    let mut ids = requested;
    ids.sort_unstable();
    ids.dedup();
    if let Some(after) = after {
        ids.retain(|id| id > &after);
    }
    let next = (ids.len() > size).then(|| json!(ids[size - 1]).to_string());
    ids.truncate(size);
    let rows = sqlx::query(concat!(
        "WITH live AS (SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND scope_id=ANY($5) AND deleted_at IS NULL AND merged_into IS NULL), ",
        "edges AS (SELECT l.source_page_id AS from_id,l.to_page_id AS to_id FROM scarlett_knowledge_links l JOIN live s ON s.id=l.source_page_id JOIN live t ON t.id=l.to_page_id ",
        "WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3 AND l.source_page_id<>l.to_page_id AND (l.source_page_id=ANY($4) OR l.to_page_id=ANY($4)) AND ",
        readable_link_item!("l", "source_page_id", "source_item_id", "$5"), " AND ", readable_link_item!("l", "to_page_id", "to_item_id", "$5"),
        " UNION ALL SELECT n.page_id,m.mention FROM scarlett_knowledge_notes n JOIN live s ON s.id=n.page_id CROSS JOIN LATERAL unnest(n.mentions) AS m(mention) JOIN live t ON t.id=m.mention ",
        "WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.deleted_at IS NULL AND n.page_id<>m.mention AND (n.page_id=ANY($4) OR m.mention=ANY($4))) ",
        "SELECT r.id,(SELECT COUNT(DISTINCT e.from_id) FROM edges e WHERE e.to_id=r.id) AS incoming,",
        "(SELECT COUNT(DISTINCT e.to_id) FROM edges e WHERE e.from_id=r.id) AS outgoing FROM unnest($4::text[]) AS r(id)"
    )).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&ids).bind(allowed)
        .fetch_all(pool).await.map_err(|cause| internal("Error counting Knowledge page links", cause))?;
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
    allowed: &[String],
) -> Response {
    match page_links_result(pool, tenant, id, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn page_links_result(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    let size = if first(params, "limit").is_some() { limit(params, "limit", 100)? } else { 200 };
    let (from, to, kind) = cursor::<(String, String, String)>(params, "cursor")?
        .map_or((None, None, None), |(from, to, kind)| (Some(from), Some(to), Some(kind)));
    let direction = first(params, "direction").unwrap_or("both");
    if !["in", "out", "both"].contains(&direction) {
        return Err(bad_query("direction", "Invalid enum value"));
    }
    let rows = sqlx::query(concat!(
        "WITH live AS (SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND scope_id=ANY($10) AND deleted_at IS NULL AND merged_into IS NULL), ",
        "raw AS (SELECT l.source_page_id AS from_id,l.to_page_id AS to_id,l.kind,l.count::bigint AS count FROM scarlett_knowledge_links l JOIN live s ON s.id=l.source_page_id JOIN live t ON t.id=l.to_page_id ",
        "WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3 AND l.source_page_id<>l.to_page_id AND ((l.source_page_id=$4 AND $5<>'in') OR (l.to_page_id=$4 AND $5<>'out')) AND ",
        readable_link_item!("l", "source_page_id", "source_item_id", "$10"), " AND ", readable_link_item!("l", "to_page_id", "to_item_id", "$10"),
        " UNION ALL SELECT n.page_id,m.mention,'note',1::bigint FROM scarlett_knowledge_notes n JOIN live s ON s.id=n.page_id CROSS JOIN LATERAL unnest(n.mentions) AS m(mention) JOIN live t ON t.id=m.mention ",
        "WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.deleted_at IS NULL AND n.page_id<>m.mention AND ((n.page_id=$4 AND $5<>'in') OR (m.mention=$4 AND $5<>'out'))) ",
        "SELECT from_id,to_id,kind,SUM(count)::bigint AS count FROM raw WHERE ($6::text IS NULL OR (from_id,to_id,kind)>($6,$7,$8)) GROUP BY from_id,to_id,kind ORDER BY from_id,to_id,kind LIMIT $9"
    )).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .bind(direction).bind(from).bind(to).bind(kind).bind(sql_index(size + 1)?).bind(allowed)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge page links", cause))?;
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
    for page in super::graph_access::readable_pages(pool, tenant, &other_ids, allowed).await?.into_values() {
        other_pages.push(scoped_page_value(pool, tenant, &page, allowed).await?);
    }
    other_pages.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    let mut body = json!({"edges":edges,"pages":other_pages,"truncated":truncated});
    if truncated {
        let row = &rows[size - 1];
        body["nextCursor"] = json!(json!([string(row, "from_id")?, string(row, "to_id")?, string(row, "kind")?]).to_string());
    }
    Ok(body)
}

pub(super) async fn graph(pool: &PgPool, tenant: &Tenant, params: &Params, user: &str) -> Response {
    match graph_result(pool, tenant, params, user).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

const GRAPH_NOTE_LIMIT: usize = 5_000;
const GRAPH_OUTSIDE_LIMIT: usize = 50;

#[derive(serde::Deserialize, serde::Serialize)]
struct GraphCursor {
    user: String,
    org: String,
    project: String,
    instance: String,
    root: Option<String>,
    depth: i32,
    path: Vec<String>,
}

async fn graph_page(
    pool: &PgPool,
    tenant: &Tenant,
    root: Option<&str>,
    after: Option<&GraphCursor>,
    maximum: usize,
    allowed: &[String],
) -> DbResult<Vec<sqlx::postgres::PgRow>> {
    sqlx::query(
        "WITH RECURSIVE walk AS (
            SELECT id, NULL::text AS parent_id, is_scope, 0 AS depth,
                   ARRAY[position,id] AS path, ARRAY[id] AS ancestors
            FROM scarlett_knowledge_pages
            WHERE org_id=$1 AND project_id=$2 AND instance_key=$3
              AND deleted_at IS NULL AND merged_into IS NULL AND scope_id=ANY($8)
              AND (($4::text IS NULL AND is_scope AND parent_id IS NULL) OR id=$4)
            UNION ALL
            SELECT c.id, c.parent_id, c.is_scope, p.depth+1,
                   p.path || ARRAY[CASE WHEN c.is_scope THEN '0' ELSE '1' END,c.position,c.id],
                   p.ancestors || c.id
            FROM walk p JOIN scarlett_knowledge_pages c ON c.parent_id=p.id
            WHERE c.org_id=$1 AND c.project_id=$2 AND c.instance_key=$3
              AND c.deleted_at IS NULL AND c.merged_into IS NULL AND c.scope_id=ANY($8)
              AND (NOT c.is_scope OR p.is_scope) AND c.id<>ALL(p.ancestors)
        ) SELECT id,parent_id,depth,path FROM walk
          WHERE $5::integer IS NULL OR (depth,path)>($5,$6::text[])
          ORDER BY depth,path LIMIT $7",
    )
    .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(root)
    .bind(after.map(|key| key.depth)).bind(after.map(|key| key.path.as_slice()))
    .bind(sql_index(maximum + 1)?).bind(allowed)
    .fetch_all(pool).await
    .map_err(|cause| internal("Error reading Knowledge graph", cause))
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
    user: &str,
) -> DbResult<Value> {
    let allowed = super::graph_access::readable_scopes(pool, tenant, user).await?;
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
    let after = cursor::<GraphCursor>(params, "cursor")?;
    if first(params, "cursor").is_some() && after.as_ref().is_none_or(|key| {
        key.user != user || key.org != tenant.org || key.project != tenant.project || key.instance != tenant.key
            || key.root.as_deref() != root || key.depth < 0
            || key.path.len() != 2 + 3 * key.depth as usize
    }) {
        return Err(bad_query("cursor", "Invalid cursor"));
    }
    if let Some(root) = root {
        let visible: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND scope_id=ANY($5) AND deleted_at IS NULL AND merged_into IS NULL)")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(root).bind(&allowed)
            .fetch_one(pool).await.map_err(|cause| internal("Error reading Knowledge graph", cause))?;
        if !visible {
            return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
        }
    }
    let mut rows = graph_page(pool, tenant, root, after.as_ref(), maximum, &allowed).await?;
    let mut truncated = rows.len() > maximum;
    rows.truncate(maximum);
    let next = if truncated {
        rows.last().map(|row| -> DbResult<String> {
            let key = GraphCursor {
                user: user.to_owned(), org: tenant.org.clone(), project: tenant.project.clone(),
                instance: tenant.key.clone(), root: root.map(str::to_owned),
                depth: row.try_get("depth").map_err(|cause| internal("Invalid graph depth", cause))?,
                path: row.try_get("path").map_err(|cause| internal("Invalid graph path", cause))?,
            };
            Ok(json!(key).to_string())
        }).transpose()?
    } else {
        None
    };
    let mut walked = Vec::with_capacity(rows.len());
    let mut edges = Vec::new();
    for row in &rows {
        let id = string(row, "id")?;
        if let Some(parent) = optional_string(row, "parent_id")? {
            edges.push(json!({"source":parent,"target":id,"kind":"parent"}));
        }
        walked.push(id);
    }
    let walked_set: HashSet<&str> = walked.iter().map(String::as_str).collect();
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
            if !walked_set.contains(target.as_str()) && !outside_seen.contains(&target) {
                if outside_wanted.len() >= GRAPH_NOTE_LIMIT {
                    truncated = true;
                    continue;
                }
                outside_seen.insert(target.clone());
                outside_wanted.push(target);
            }
        }
    }
    let existing = super::graph_access::readable_pages(pool, tenant, &outside_wanted, &allowed).await?;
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
    let pages = super::graph_access::readable_pages(pool, tenant, &included, &allowed).await?;
    let included_set: HashSet<String> = included.iter().filter(|id| pages.contains_key(*id)).cloned().collect();
    for ((source, target), count) in mention_counts {
        if included_set.contains(&source) && included_set.contains(&target) {
            edges.push(json!({"source":source,"target":target,"kind":"mention","count":count}));
        }
    }
    let mut page_values = Vec::new();
    for id in &included {
        if let Some(page) = pages.get(id) {
            let mut value = labelled_page(pool, tenant, page).await?;
            if let Some(sequence) = sequence_summary(pool, tenant, page, &allowed).await? {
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
    let (grants, denials) = scope_access(pool, tenant, &pages, &included, &allowed).await?;
    Ok(json!({"pages":page_values,"outsideIds":outside,"edges":edges,"pinnedIds":pinned,"truncated":truncated,"grants":grants,"denials":denials,"nextCursor":next}))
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
    allowed: &[String],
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
    let addresses: Vec<&str> = rules.iter().map(|(_, _, principal, _)| principal.as_str()).collect();
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND address=ANY($4) AND scope_id=ANY($5) AND deleted_at IS NULL AND merged_into IS NULL ORDER BY id LIMIT 10001")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&addresses).bind(allowed)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge access", cause))?;
    if rows.len() > 10000 {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "Knowledge access limit exceeded"));
    }
    let mut principals = HashMap::new();
    for row in &rows {
        let principal_page = page(row)?;
        if let Some(address) = principal_page.address.clone() {
            principals.insert(address, principal_page);
        }
    }
    let mut grants = Vec::new();
    let mut denials = Vec::new();
    for (target, key, principal, role) in rules {
        let principal_page = principals.get(principal.as_str());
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
