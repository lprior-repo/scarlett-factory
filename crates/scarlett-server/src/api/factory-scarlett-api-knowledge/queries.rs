use super::{
    common::*,
    reads::{all_links, all_pages, contains_word, labelled_page, page_by_id},
};
use axum::{http::StatusCode, response::Response};
use scarlett_runtime::knowledge::{
    HitKind, SearchRank, SequenceCursor, compare_positions, compare_search_hits,
    decode_sequence_cursor, encode_sequence_cursor, field_points, search_term_weights,
    search_words, sequence_item_search_text, sequence_type_filter, sequence_type_matches,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

pub(super) async fn search(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match search_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn search_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
) -> DbResult<Value> {
    let query = match first(params, "q") {
        Some(query) if !query.is_empty() && query.chars().count() <= 200 => query,
        _ => return Err(bad_query("q", "Expected 1 to 200 characters")),
    };
    let words = search_words(query).map_err(|cause| error(StatusCode::BAD_REQUEST, cause.0))?;
    let size = limit(params, "limit", 20)?;
    let scopes = match params.get("scopeId") {
        None => Vec::new(),
        Some(_) => identifiers(params, "scopeId", 20)?,
    };
    if words.is_empty() {
        return Ok(json!({"results":[]}));
    }
    let phrase = scarlett_runtime::knowledge::canonical_name(query);
    let pages = all_pages(pool, tenant)
        .await?
        .into_iter()
        .filter(|page| !page.is_scope && (scopes.is_empty() || scopes.contains(&page.scope_id)))
        .collect::<Vec<_>>();
    let page_ids: HashSet<String> = pages.iter().map(|page| page.id.clone()).collect();
    let notes=fetch_notes(pool,tenant,"SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND deleted_at IS NULL").await?
        .into_iter().filter(|note|page_ids.contains(&note.page_id)).collect::<Vec<_>>();
    let page_by_id: HashMap<String, &Page> =
        pages.iter().map(|page| (page.id.clone(), page)).collect();
    let df = words
        .iter()
        .map(|word| {
            pages
                .iter()
                .filter(|page| {
                    let name = page.json["name"].as_str().unwrap_or_default();
                    let description = page.json["description"].as_str().unwrap_or_default();
                    let body = page.json["body"].as_str().unwrap_or_default();
                    contains_word(name, word)
                        || contains_word(description, word)
                        || contains_word(body, word)
                })
                .count() as u64
                + notes
                    .iter()
                    .filter(|note| contains_word(&note.text, word))
                    .count() as u64
        })
        .collect::<Vec<_>>();
    let weights = search_term_weights(&df, (pages.len() + notes.len()) as u64);
    let mut ranked = Vec::new();
    for page in &pages {
        let name = page.json["name"].as_str().unwrap_or_default();
        let description = page.json["description"].as_str().unwrap_or_default();
        let body = page.json["body"].as_str().unwrap_or_default();
        let mut matched = 0;
        let mut score = 0;
        let mut points = 0;
        for (index, word) in words.iter().enumerate() {
            let field = field_points(
                contains_word(name, word),
                contains_word(description, word) && !contains_word(name, word),
                contains_word(body, word)
                    && !contains_word(name, word)
                    && !contains_word(description, word),
            );
            if field > 0 {
                matched += 1;
                score += weights[index];
                points += field;
            }
        }
        if matched == 0 {
            continue;
        }
        let tier = if scarlett_runtime::knowledge::canonical_name(name).contains(&phrase) {
            0
        } else {
            1
        };
        ranked.push((
            SearchRank {
                tier,
                score,
                matched,
                points,
                updated_at: page.updated_at,
                kind: HitKind::Page,
                id: page.id.clone(),
            },
            0usize,
        ));
    }
    for (index, note) in notes.iter().enumerate() {
        let mut matched = 0;
        let mut score = 0;
        for (word_index, word) in words.iter().enumerate() {
            if contains_word(&note.text, word) {
                matched += 1;
                score += weights[word_index];
            }
        }
        if matched == 0 {
            continue;
        }
        ranked.push((
            SearchRank {
                tier: 1,
                score,
                matched,
                points: matched,
                updated_at: note.updated_at,
                kind: HitKind::Note,
                id: note.id.clone(),
            },
            index + 1,
        ));
    }
    ranked.sort_by(|left, right| compare_search_hits(&left.0, &right.0));
    let mut results = Vec::new();
    for (rank, note_index) in ranked.into_iter().take(size) {
        if rank.kind == HitKind::Page {
            let Some(page) = pages.iter().find(|page| page.id == rank.id) else {
                continue;
            };
            results.push(json!({"type":"page","page":labelled_page(pool,tenant,page).await?}));
        } else {
            let Some(note) = note_index.checked_sub(1).and_then(|index| notes.get(index)) else {
                continue;
            };
            let Some(page) = page_by_id.get(&note.page_id) else {
                continue;
            };
            results.push(json!({"type":"note","note":note.json,"page":labelled_page(pool,tenant,page).await?}));
        }
    }
    Ok(json!({"results":results}))
}

pub(super) async fn activity(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match activity_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn activity_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
) -> DbResult<Value> {
    let size = limit(params, "limit", 25)?;
    let offset = offset_cursor(params, "cursor")?;
    let scope = id_param(params, "scopeId")?;
    let page_filter = id_param(params, "pageId")?;
    let rows=sqlx::query("SELECT a.*,p.scope_id AS readable_scope_id FROM scarlett_knowledge_activity a JOIN scarlett_knowledge_pages p ON p.org_id=a.org_id AND p.project_id=a.project_id AND p.instance_key=a.instance_key AND p.id=a.page_id AND p.deleted_at IS NULL AND p.merged_into IS NULL WHERE a.org_id=$1 AND a.project_id=$2 AND a.instance_key=$3 AND ($4::text IS NULL OR p.scope_id=$4) AND ($5::text IS NULL OR a.page_id=$5) AND (a.note_id IS NULL OR EXISTS (SELECT 1 FROM scarlett_knowledge_notes n WHERE n.org_id=a.org_id AND n.project_id=a.project_id AND n.instance_key=a.instance_key AND n.id=a.note_id AND n.deleted_at IS NULL)) ORDER BY a.created_at DESC,a.id DESC LIMIT $6 OFFSET $7")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(scope).bind(page_filter)
        .bind(sql_index(size.saturating_add(1))?).bind(sql_index(offset)?).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge activity",cause))?;
    let next = (rows.len() > size).then(|| offset.saturating_add(size).to_string());
    let mut events = Vec::new();
    for row in rows.iter().take(size) {
        let mut event = json!({"id":string(row,"id")?,"action":string(row,"action")?,"scopeId":string(row,"readable_scope_id")?,"pageId":string(row,"page_id")?,"provenance":json_column(row,"provenance")?,"createdAt":date(required_date(row,"created_at")?)});
        if let Some(note_id) = optional_string(row, "note_id")? {
            event["noteId"] = json!(note_id);
        }
        events.push(event);
    }
    let mut body = json!({"events":events});
    if let Some(next) = next {
        body["nextCursor"] = json!(next);
    }
    Ok(body)
}

pub(super) fn item_key_cmp(
    left_time: i64,
    left_position: Option<&str>,
    left_id: &str,
    right_time: i64,
    right_position: Option<&str>,
    right_id: &str,
) -> std::cmp::Ordering {
    let ordering = match (left_position, right_position) {
        (Some(left), Some(right)) => left.cmp(right),
        _ => left_time.cmp(&right_time),
    };
    ordering.then_with(|| left_id.cmp(right_id))
}

pub(super) fn item_cmp(
    left: &Item,
    right: &Item,
    _position: bool,
    ascending: bool,
) -> std::cmp::Ordering {
    let ordering = item_key_cmp(
        left.occurred_at
            .map(|date| date.as_millisecond())
            .unwrap_or(0),
        left.position.as_deref(),
        &left.id,
        right
            .occurred_at
            .map(|date| date.as_millisecond())
            .unwrap_or(0),
        right.position.as_deref(),
        &right.id,
    );
    if ascending {
        ordering
    } else {
        ordering.reverse()
    }
}

pub(super) async fn sequence(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
) -> Response {
    match sequence_result(pool, tenant, id, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn sequence_result(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
) -> DbResult<Value> {
    if first(params, "itemId").is_some() && params.len() > 1 {
        return Err(bad_query(
            "root",
            "Use itemId without other sequence query parameters",
        ));
    }
    if page_by_id(pool, tenant, id).await?.is_none() {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    }
    let sequence=sqlx::query("SELECT * FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
    let Some(sequence) = sequence else {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    };
    if let Some(item_id) = first(params, "itemId") {
        if item_id.is_empty() || item_id.chars().count() > 256 {
            return Err(bad_query("itemId", "Expected 1 to 256 characters"));
        }
        let row=sqlx::query("SELECT * FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(item_id).fetch_optional(pool).await
            .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
        let Some(row) = row else {
            return Err(error(StatusCode::NOT_FOUND, "Knowledge item not found"));
        };
        if optional_date(&row, "deleted_at")?.is_some() {
            return Err(error(StatusCode::NOT_FOUND, "Knowledge item not found"));
        }
        return Ok(json!({"items":[item_json(&row)?],"nextCursor":null}));
    }
    let position = string(&sequence, "order_by")? == "position";
    let since = timestamp_param(params, "since")?;
    let until = timestamp_param(params, "until")?;
    if position && (since.is_some() || until.is_some()) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "A position sequence has no date range; leave out since and until.",
        ));
    }
    let cursor = first(params, "cursor")
        .filter(|value| !value.is_empty())
        .map(|value| {
            decode_sequence_cursor(value, position)
                .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid sequence cursor"))
        })
        .transpose()?;
    let order = match first(params, "order") {
        None => {
            if position {
                "asc"
            } else {
                "desc"
            }
        }
        Some("asc") => "asc",
        Some("desc") => "desc",
        Some(_) => return Err(bad_query("order", "Invalid enum value")),
    };
    let include_deleted = match first(params, "includeDeleted") {
        None | Some("true") => true,
        Some("false") => false,
        Some(_) => return Err(bad_query("includeDeleted", "Invalid enum value")),
    };
    let untyped = match first(params, "untyped") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err(bad_query("untyped", "Invalid enum value")),
    };
    let types = params.get("type").cloned();
    let filter = sequence_type_filter(types.as_deref(), untyped)
        .map_err(|cause| bad_query("type", &cause.0))?;
    let size = limit(
        params,
        "limit",
        if first(params, "q").is_some() { 20 } else { 50 },
    )?;
    let rows=sqlx::query("SELECT * FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 ORDER BY id LIMIT 5000")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
    let mut items = rows.iter().map(item).collect::<DbResult<Vec<_>>>()?;
    items.retain(|item| {
        (include_deleted || item.deleted_at.is_none())
            && since.is_none_or(|since| item.occurred_at.is_some_and(|date| date >= since))
            && until.is_none_or(|until| item.occurred_at.is_some_and(|date| date < until))
            && sequence_type_matches(filter.as_ref(), item.item_type.as_deref())
    });
    if let Some(query) = first(params, "q") {
        if query.is_empty() || query.chars().count() > 200 {
            return Err(bad_query("q", "Expected 1 to 200 characters"));
        }
        let words = search_words(query).map_err(|cause| error(StatusCode::BAD_REQUEST, cause.0))?;
        let mut matched = Vec::new();
        for item in items {
            if item.deleted_at.is_some() {
                continue;
            }
            let text = sequence_item_search_text(
                item.title.as_deref(),
                item.body.as_deref(),
                &item.links,
                item.properties.as_ref(),
            );
            let terms = words
                .iter()
                .filter(|word| text.contains(word.as_str()))
                .count();
            if terms > 0 {
                matched.push((terms, item));
            }
        }
        matched.sort_by(|left, right| {
            let left_time = if position {
                i64::MIN
            } else {
                left.1
                    .occurred_at
                    .map(|date| date.as_millisecond())
                    .unwrap_or(i64::MIN)
            };
            let right_time = if position {
                i64::MIN
            } else {
                right
                    .1
                    .occurred_at
                    .map(|date| date.as_millisecond())
                    .unwrap_or(i64::MIN)
            };
            right
                .0
                .cmp(&left.0)
                .then_with(|| right_time.cmp(&left_time))
                .then_with(|| {
                    compare_positions(left.1.position.as_deref(), right.1.position.as_deref())
                })
                .then_with(|| left.1.id.cmp(&right.1.id))
        });
        let items = matched
            .into_iter()
            .take(size)
            .map(|entry| entry.1.json)
            .collect::<Vec<_>>();
        return Ok(json!({"items":items,"nextCursor":null}));
    }
    let ascending = order == "asc";
    items.sort_by(|left, right| item_cmp(left, right, position, ascending));
    if let Some(cursor) = cursor {
        items.retain(|item| {
            let ordering = match &cursor {
                SequenceCursor::Timeline {
                    occurred_at,
                    id: cursor_id,
                } => item_key_cmp(
                    item.occurred_at
                        .map(|date| date.as_millisecond())
                        .unwrap_or(0),
                    item.position.as_deref(),
                    &item.id,
                    *occurred_at,
                    None,
                    cursor_id,
                ),
                SequenceCursor::Position {
                    position: cursor_position,
                    id: cursor_id,
                } => item_key_cmp(
                    item.occurred_at
                        .map(|date| date.as_millisecond())
                        .unwrap_or(0),
                    item.position.as_deref(),
                    &item.id,
                    0,
                    Some(cursor_position),
                    cursor_id,
                ),
            };
            if ascending {
                ordering == std::cmp::Ordering::Greater
            } else {
                ordering == std::cmp::Ordering::Less
            }
        });
    }
    let next = if items.len() > size {
        items.get(size - 1).map(|item| {
            encode_sequence_cursor(item.occurred_at, item.position.as_deref(), &item.id)
        })
    } else {
        None
    };
    let items = items
        .into_iter()
        .take(size)
        .map(|item| item.json)
        .collect::<Vec<_>>();
    Ok(json!({"items":items,"nextCursor":next}))
}
