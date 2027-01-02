use super::common::*;
use axum::{http::StatusCode, response::Response};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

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
    let cursor = first(params, "cursor").filter(|value| !value.is_empty());
    let offset = offset_cursor(params, "cursor")?;
    if let Some(parent) = parent {
        if page_by_id(pool, tenant, parent).await?.is_none() {
            return Ok(json!({"pages":[],"truncated":false}));
        }
    }
    if parent.is_none() && cursor.is_some() {
        return Ok(json!({"pages":[],"truncated":false}));
    }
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
        for row in rows.iter().take(1000) {
            selected.push((page(row)?, truncated));
        }
    }
    let mut next = None;
    if let Some(parent) = parent {
        let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND NOT is_scope AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position,id LIMIT $5 OFFSET $6")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(parent)
            .bind(sql_index(size.saturating_add(1))?).bind(sql_index(offset)?).fetch_all(pool).await
            .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        if rows.len() > size {
            next = Some(offset.saturating_add(size).to_string());
        }
        selected.extend(
            rows.iter()
                .take(size)
                .map(|row| page(row).map(|page| (page, false)))
                .collect::<DbResult<Vec<_>>>()?,
        );
    }
    let mut pages = Vec::new();
    for (page, capped) in selected {
        let mut value = labelled_page(pool, tenant, &page).await?;
        let count = sqlx::query("SELECT count(*) AS count FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page.id).fetch_one(pool).await
            .map_err(|cause| internal("Error reading Knowledge tree", cause))?;
        value["childCount"] = json!(
            count
                .try_get::<i64, _>("count")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        );
        if capped {
            value["childCountCapped"] = json!(true);
        }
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
    let offset = offset_cursor(params, "noteCursor")?;
    let Some(page) = resolve_page(pool, tenant, reference).await? else {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
    };
    let id = page.id.as_str();
    let note_rows = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $5 OFFSET $6")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .bind(sql_index(size.saturating_add(1))?).bind(sql_index(offset)?).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge page", cause))?;
    let next = (note_rows.len() > size).then(|| offset.saturating_add(size).to_string());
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
    let mut ids = requested
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    ids.sort();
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
    Ok(json!({"counts":counts}))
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
    let direction = first(params, "direction").unwrap_or("both");
    if !["in", "out", "both"].contains(&direction) {
        return Err(bad_query("direction", "Invalid enum value"));
    }
    if page_by_id(pool, tenant, id).await?.is_none() {
        return Ok(json!({"edges":[],"pages":[],"truncated":false}));
    }
    let rows = sqlx::query(
        "WITH live AS (SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL AND merged_into IS NULL), raw AS (SELECT l.source_page_id AS from_id,l.to_page_id AS to_id,l.kind AS kind,l.count::bigint AS count FROM scarlett_knowledge_links l WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3 AND l.to_page_id IS NOT NULL AND l.source_page_id<>l.to_page_id AND ((l.source_page_id=$4 AND $5<>'in') OR (l.to_page_id=$4 AND $5<>'out')) AND EXISTS(SELECT 1 FROM live s WHERE s.id=l.source_page_id) AND EXISTS(SELECT 1 FROM live t WHERE t.id=l.to_page_id) UNION ALL SELECT n.page_id,m.mention,'note',1::bigint FROM scarlett_knowledge_notes n CROSS JOIN LATERAL unnest(n.mentions) AS m(mention) WHERE n.org_id=$1 AND n.project_id=$2 AND n.instance_key=$3 AND n.deleted_at IS NULL AND n.page_id<>m.mention AND ((n.page_id=$4 AND $5<>'in') OR (m.mention=$4 AND $5<>'out')) AND EXISTS(SELECT 1 FROM live s WHERE s.id=n.page_id) AND EXISTS(SELECT 1 FROM live t WHERE t.id=m.mention)) SELECT from_id,to_id,kind,SUM(count)::bigint AS count FROM raw GROUP BY from_id,to_id,kind ORDER BY from_id,to_id,kind LIMIT 201",
    )
    .bind(&tenant.org)
    .bind(&tenant.project)
    .bind(&tenant.key)
    .bind(id)
    .bind(direction)
    .fetch_all(pool)
    .await
    .map_err(|cause| internal("Error reading Knowledge page links", cause))?;
    let truncated = rows.len() > 200;
    let mut edges = Vec::new();
    let mut other = HashSet::new();
    for row in rows.iter().take(200) {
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
    Ok(json!({"edges":edges,"pages":other_pages,"truncated":truncated}))
}

pub(super) async fn graph(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match graph_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn graph_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
) -> DbResult<Value> {
    let root = id_param(params, "rootId")?;
    let maximum = match first(params, "maxPages") {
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
    let all = all_pages(pool, tenant).await?;
    let by_id: HashMap<String, Page> = all
        .into_iter()
        .map(|page| (page.id.clone(), page))
        .collect();
    let mut queue = VecDeque::new();
    let mut walked = Vec::new();
    let mut walked_set = HashSet::new();
    if let Some(root) = root {
        if !by_id.contains_key(root) {
            return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
        }
        queue.push_back(root.to_owned());
    } else {
        let mut roots: Vec<Page> = by_id
            .values()
            .filter(|page| page.is_scope && page.parent_id.is_none())
            .cloned()
            .collect();
        roots.sort_by(page_cmp);
        queue.extend(roots.into_iter().map(|page| page.id));
    }
    let mut edges = Vec::new();
    let mut truncated = false;
    while let Some(id) = queue.pop_front() {
        if walked_set.contains(&id) {
            continue;
        }
        if walked.len() >= maximum {
            truncated = true;
            break;
        }
        walked_set.insert(id.clone());
        walked.push(id.clone());
        let Some(parent) = by_id.get(&id) else {
            continue;
        };
        let mut children: Vec<Page> = by_id
            .values()
            .filter(|page| {
                page.parent_id.as_deref() == Some(id.as_str())
                    && (!page.is_scope || parent.is_scope)
            })
            .cloned()
            .collect();
        children.sort_by(|left, right| {
            right
                .is_scope
                .cmp(&left.is_scope)
                .then_with(|| page_cmp(left, right))
        });
        for child in children {
            if walked_set.contains(&child.id) {
                continue;
            }
            if walked.len() + queue.len() >= maximum {
                truncated = true;
                break;
            }
            edges.push(json!({"source":id,"target":child.id,"kind":"parent"}));
            queue.push_back(child.id);
        }
    }
    let notes=fetch_notes(pool,tenant,"SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL").await?;
    let mut mention_counts: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut outside_wanted = Vec::new();
    let mut outside_seen = HashSet::new();
    let mut notes_read = 0usize;
    'sources: for source in &walked {
        let mut notes: Vec<Note> = notes
            .iter()
            .filter(|note| note.page_id == *source)
            .cloned()
            .collect();
        notes.sort_by(note_oldest);
        for note in notes {
            if notes_read >= 5000 {
                truncated = true;
                break 'sources;
            }
            notes_read += 1;
            let mut targets = note.mentions.clone();
            targets.sort();
            targets.dedup();
            for target in targets {
                if target == *source {
                    continue;
                }
                *mention_counts
                    .entry((source.clone(), target.clone()))
                    .or_default() += 1;
                if !walked_set.contains(&target) && outside_seen.insert(target.clone()) {
                    outside_wanted.push(target);
                }
            }
        }
    }
    let mut included = walked.clone();
    let mut outside = Vec::new();
    for id in outside_wanted {
        if !by_id.contains_key(&id) {
            continue;
        }
        if outside.len() >= 50 {
            truncated = true;
            break;
        }
        outside.push(id.clone());
        included.push(id);
    }
    for ((source, target), count) in mention_counts {
        if included.contains(&source) && included.contains(&target) {
            edges.push(json!({"source":source,"target":target,"kind":"mention","count":count}));
        }
    }
    let mut pages = Vec::new();
    for id in &included {
        if let Some(page) = by_id.get(id) {
            let mut value = labelled_page(pool, tenant, page).await?;
            if let Some(sequence) = sequence_summary(pool, tenant, page).await? {
                value["sequence"] = sequence;
            }
            pages.push(value);
        }
    }
    let pin_rows=sqlx::query("SELECT page_id FROM scarlett_knowledge_pins WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND kind='page' ORDER BY page_id LIMIT 1000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge graph",cause))?;
    let pinned_ids: HashSet<String> = pin_rows
        .iter()
        .map(|row| string(row, "page_id"))
        .collect::<DbResult<_>>()?;
    let pinned = included
        .iter()
        .filter(|id| pinned_ids.contains(*id))
        .cloned()
        .collect::<Vec<_>>();
    let (grants, denials) = scope_access(pool, tenant, &by_id, &included).await?;
    let mut body = json!({"pages":pages,"outsideIds":outside,"edges":edges,"pinnedIds":pinned,"truncated":truncated,"grants":grants});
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
    let mut grants = Vec::new();
    let mut denials = Vec::new();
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
            let role = rule.get("role").and_then(Value::as_str).unwrap_or("viewer");
            let principal_id = pages
                .values()
                .find(|page| page.address.as_deref() == Some(principal.as_str()))
                .map(|page| page.id.clone());
            if role == "none" {
                let mut denial = json!({"principal":principal,"target":id,"declaredOn":key});
                if let Some(principal_id) = principal_id {
                    denial["principalId"] = json!(principal_id);
                }
                if let Some(label) = pages
                    .values()
                    .find(|page| page.address.as_deref() == Some(principal.as_str()))
                    .map(|page| page.id.clone())
                {
                    if let Some(scope) = pages.get(&label) {
                        if let Some(text) = display_label(pool, tenant, scope).await? {
                            denial["principalLabel"] = json!(text);
                        }
                    }
                }
                denials.push(denial);
            } else {
                let mut grant = json!({"principal":principal,"target":id,"role":role});
                if let Some(principal_id) = principal_id {
                    grant["principalId"] = json!(principal_id);
                }
                grants.push(grant);
            }
        }
    }
    Ok((grants, denials))
}

pub(super) fn contains_word(text: &str, word: &str) -> bool {
    text.to_lowercase().contains(word)
}
