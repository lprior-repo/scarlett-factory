use super::{
    common::*,
    graph_access::readable_item_page,
    reads::labelled_page,
};
use axum::{http::StatusCode, response::Response};
use jiff::Timestamp;
use scarlett_runtime::knowledge::{
    HitKind, SearchRank, SequenceCursor, SequenceTypeFilter, compare_search_hits,
    decode_sequence_cursor, encode_sequence_cursor, epoch_millis, search_phrase,
    search_term_weights, search_words, sequence_type_filter,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, postgres::PgRow};
use std::collections::{HashMap, HashSet};

pub(super) async fn search(pool: &PgPool, tenant: &Tenant, params: &Params) -> Response {
    match search_result(pool, tenant, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

type SearchCursor = (i64, i64, i64, i64, i64, i64, String);

fn finish_ranked_query(sql: &mut QueryBuilder<'_, Postgres>, kind: i64, after: Option<&SearchCursor>, size: usize) -> DbResult<()> {
    sql.push(") SELECT * FROM ranked");
    if let Some((tier, score, matched, points, time, cursor_kind, id)) = after {
        sql.push(" WHERE (search_tier,-search_score,-search_matched,-search_points,-(extract(epoch FROM updated_at)*1000000)::bigint,");
        sql.push_bind(kind);
        sql.push(",id COLLATE \"C\") > (");
        let mut tuple = sql.separated(",");
        tuple.push_bind(*tier).push_bind(*score).push_bind(*matched).push_bind(*points).push_bind(*time).push_bind(*cursor_kind).push_bind(id.clone());
        sql.push(")");
    }
    sql.push(" ORDER BY search_tier,search_score DESC,search_matched DESC,search_points DESC,updated_at DESC,id COLLATE \"C\" ASC LIMIT ");
    sql.push_bind(sql_index(size + 1)?);
    Ok(())
}

const TIMELINE_KEY: &str = "occurred_at_ms";
const SEARCH_WHITESPACE: &str = "E'[ \\t\\n\\x0B\\f\\r\\u1680\\u2028\\u2029\\uFEFF]+'";
const PAGE_WORD_MATCH: &str = "strpos(lower(p.name),w.word)>0 OR strpos(lower(coalesce(p.description,'')),w.word)>0 OR strpos(lower(coalesce(p.body,'')),w.word)>0";
const NOTE_WORD_MATCH: &str = "strpos(lower(n.text),w.word)>0";

fn push_live_knowledge<'a>(
    sql: &mut QueryBuilder<'a, Postgres>,
    tenant: &'a Tenant,
    scopes: &'a [String],
) {
    sql.push("WITH live_pages AS (SELECT *,lower(btrim(regexp_replace(normalize(name,NFKC),");
    sql.push(SEARCH_WHITESPACE);
    sql.push(",' ','g'))) AS search_name FROM scarlett_knowledge_pages WHERE org_id=");
    sql.push_bind(tenant.org.as_str());
    sql.push(" AND project_id=");
    sql.push_bind(tenant.project.as_str());
    sql.push(" AND instance_key=");
    sql.push_bind(tenant.key.as_str());
    sql.push(" AND deleted_at IS NULL AND merged_into IS NULL AND NOT is_scope");
    if !scopes.is_empty() {
        sql.push(" AND scope_id=ANY(");
        sql.push_bind(scopes);
        sql.push(")");
    }
    sql.push("), live_notes AS (SELECT n.* FROM scarlett_knowledge_notes n JOIN live_pages p ON p.org_id=n.org_id AND p.project_id=n.project_id AND p.instance_key=n.instance_key AND p.id=n.page_id WHERE n.deleted_at IS NULL)");
}

fn push_words<'a>(sql: &mut QueryBuilder<'a, Postgres>, words: &'a [String]) {
    sql.push(", words AS (SELECT ord,word FROM unnest(");
    sql.push_bind(words);
    sql.push("::text[]) WITH ORDINALITY AS u(word,ord))");
}

fn push_weighted_words<'a>(
    sql: &mut QueryBuilder<'a, Postgres>,
    words: &'a [String],
    weights: &'a [i64],
) {
    sql.push(", words AS (SELECT ord,word,weight FROM unnest(");
    sql.push_bind(words);
    sql.push("::text[],");
    sql.push_bind(weights);
    sql.push("::bigint[]) WITH ORDINALITY AS u(word,weight,ord))");
}

fn search_number(row: &PgRow, column: &str) -> DbResult<u64> {
    Ok(row
        .try_get::<i64, _>(column)
        .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?
        .max(0) as u64)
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
    let after = cursor::<SearchCursor>(params, "cursor")?;
    let scopes = match params.get("scopeId") {
        None => Vec::new(),
        Some(_) => identifiers(params, "scopeId", 20)?,
    };
    if words.is_empty() {
        return Ok(json!({"results":[]}));
    }
    let phrase = search_phrase(query);
    let mut df_sql = QueryBuilder::<Postgres>::new("");
    push_live_knowledge(&mut df_sql, tenant, &scopes);
    df_sql.push(", corpus AS (SELECT lower(name) AS first_text,lower(coalesce(description,'')) AS second_text,lower(coalesce(body,'')) AS third_text FROM live_pages UNION ALL SELECT lower(text),'','' FROM live_notes)");
    push_words(&mut df_sql, &words);
    df_sql.push(" SELECT w.ord,(SELECT count(*) FROM corpus c WHERE strpos(c.first_text,w.word)>0 OR strpos(c.second_text,w.word)>0 OR strpos(c.third_text,w.word)>0) AS n,(SELECT count(*) FROM corpus) AS total FROM words w ORDER BY w.ord");
    let df_rows = df_sql
        .build()
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error searching Knowledge", cause))?;
    let mut df = vec![0_u64; words.len()];
    let mut total = 0_u64;
    for row in &df_rows {
        let ord = row
            .try_get::<i64, _>("ord")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        let Some(index) = usize::try_from(ord).ok().and_then(|ord| ord.checked_sub(1)) else {
            continue;
        };
        if index >= df.len() {
            continue;
        }
        df[index] = search_number(row, "n")?;
        total = search_number(row, "total")?;
    }
    let weights = search_term_weights(&df, total);
    let sql_weights = weights
        .iter()
        .map(|weight| *weight as i64)
        .collect::<Vec<_>>();
    let mut page_sql = QueryBuilder::<Postgres>::new("");
    push_live_knowledge(&mut page_sql, tenant, &scopes);
    push_weighted_words(&mut page_sql, &words, &sql_weights);
    page_sql.push(", ranked AS (SELECT p.*,(CASE WHEN strpos(p.search_name,");
    page_sql.push_bind(phrase.as_str());
    page_sql.push(")>0 THEN 0 ELSE 1 END)::bigint AS search_tier,(SELECT coalesce(sum(w.weight),0)::bigint FROM words w WHERE ");
    page_sql.push(PAGE_WORD_MATCH);
    page_sql.push(") AS search_score,(SELECT count(*) FROM words w WHERE ");
    page_sql.push(PAGE_WORD_MATCH);
    page_sql.push(") AS search_matched,(SELECT coalesce(sum(CASE WHEN strpos(lower(p.name),w.word)>0 THEN 3 WHEN strpos(lower(coalesce(p.description,'')),w.word)>0 THEN 2 ELSE 1 END),0)::bigint FROM words w WHERE ");
    page_sql.push(PAGE_WORD_MATCH);
    page_sql
        .push(") AS search_points FROM live_pages p WHERE EXISTS (SELECT 1 FROM words w WHERE ");
    page_sql.push(PAGE_WORD_MATCH);
    page_sql.push(")");
    finish_ranked_query(&mut page_sql, 0, after.as_ref(), size)?;
    let page_rows = page_sql
        .build()
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error searching Knowledge", cause))?;
    let mut note_sql = QueryBuilder::<Postgres>::new("");
    push_live_knowledge(&mut note_sql, tenant, &scopes);
    push_weighted_words(&mut note_sql, &words, &sql_weights);
    note_sql.push(", ranked AS (SELECT n.*,1::bigint AS search_tier,(SELECT coalesce(sum(w.weight),0)::bigint FROM words w WHERE ");
    note_sql.push(NOTE_WORD_MATCH);
    note_sql.push(") AS search_score,(SELECT count(*) FROM words w WHERE ");
    note_sql.push(NOTE_WORD_MATCH);
    note_sql.push(") AS search_matched,(SELECT count(*) FROM words w WHERE ");
    note_sql.push(NOTE_WORD_MATCH);
    note_sql
        .push(") AS search_points FROM live_notes n WHERE EXISTS (SELECT 1 FROM words w WHERE ");
    note_sql.push(NOTE_WORD_MATCH);
    note_sql.push(")");
    finish_ranked_query(&mut note_sql, 1, after.as_ref(), size)?;
    let note_rows = note_sql
        .build()
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error searching Knowledge", cause))?;
    let mut hits: Vec<(SearchRank, String)> = Vec::new();
    let mut pages: HashMap<String, Page> = HashMap::new();
    let mut notes: HashMap<String, Note> = HashMap::new();
    for row in &page_rows {
        let page = page(row)?;
        let rank = SearchRank {
            tier: search_number(row, "search_tier")? as u8,
            score: search_number(row, "search_score")?,
            matched: search_number(row, "search_matched")?,
            points: search_number(row, "search_points")?,
            updated_at: page.updated_at,
            kind: HitKind::Page,
            id: page.id.clone(),
        };
        let id = page.id.clone();
        hits.push((rank, id.clone()));
        pages.insert(id, page);
    }
    for row in &note_rows {
        let note = note(row)?;
        let matched = search_number(row, "search_matched")?;
        let rank = SearchRank {
            tier: 1,
            score: search_number(row, "search_score")?,
            matched,
            points: matched,
            updated_at: note.updated_at,
            kind: HitKind::Note,
            id: note.id.clone(),
        };
        let page_id = note.page_id.clone();
        notes.insert(note.id.clone(), note);
        hits.push((rank, page_id));
    }
    hits.sort_by(|left, right| compare_search_hits(&left.0, &right.0));
    let next = (hits.len() > size).then(|| {
        let rank = &hits[size - 1].0;
        json!([rank.tier, -(rank.score as i64), -(rank.matched as i64), -(rank.points as i64), -rank.updated_at.as_microsecond(), if rank.kind == HitKind::Page { 0 } else { 1 }, rank.id]).to_string()
    });
    hits.truncate(size);
    let mut missing = HashSet::new();
    for (rank, page_id) in &hits {
        let id = if rank.kind == HitKind::Page {
            &rank.id
        } else {
            page_id
        };
        if !pages.contains_key(id) {
            missing.insert(id.clone());
        }
    }
    if !missing.is_empty() {
        let ids = missing.into_iter().collect::<Vec<_>>();
        let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=ANY($4) AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&tenant.org)
            .bind(&tenant.project)
            .bind(&tenant.key)
            .bind(ids)
            .fetch_all(pool)
            .await
            .map_err(|cause| internal("Error searching Knowledge", cause))?;
        for row in &rows {
            let page = page(row)?;
            pages.insert(page.id.clone(), page);
        }
    }
    let mut results = Vec::new();
    for (rank, page_id) in hits {
        let relevance = json!({"matchedTerms":rank.matched,"weightedScore":rank.score,"exactNamePhrase":rank.kind == HitKind::Page && rank.tier == 0});
        match rank.kind {
            HitKind::Page => {
                let Some(page) = pages.get(&rank.id) else {
                    continue;
                };
                results.push(json!({"type":"page","page":labelled_page(pool,tenant,page).await?,"source":{"type":"page","id":page.id},"relevance":relevance}));
            }
            HitKind::Note => {
                let (Some(note), Some(page)) = (notes.get(&rank.id), pages.get(&page_id)) else {
                    continue;
                };
                results.push(json!({"type":"note","note":note.json,"page":labelled_page(pool,tenant,page).await?,"source":{"type":"note","id":note.id,"pageId":page.id},"relevance":relevance}));
            }
        }
    }
    let mut body = json!({"results":results});
    if let Some(next) = next {
        body["nextCursor"] = json!(next);
    }
    Ok(body)
}

pub(super) async fn activity(pool: &PgPool, tenant: &Tenant, params: &Params, allowed: &[String]) -> Response {
    match activity_result(pool, tenant, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn activity_result(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    let size = limit(params, "limit", 25)?;
    let (time, after_id) = time_cursor(params, "cursor")?;
    let scope = id_param(params, "scopeId")?;
    let page_filter = id_param(params, "pageId")?;
    let rows=sqlx::query("SELECT a.*,p.scope_id AS readable_scope_id FROM scarlett_knowledge_activity a JOIN scarlett_knowledge_pages p ON p.org_id=a.org_id AND p.project_id=a.project_id AND p.instance_key=a.instance_key AND p.id=a.page_id AND p.scope_id=ANY($9) AND p.deleted_at IS NULL AND p.merged_into IS NULL WHERE a.org_id=$1 AND a.project_id=$2 AND a.instance_key=$3 AND ($4::text IS NULL OR p.scope_id=$4) AND ($5::text IS NULL OR a.page_id=$5) AND (a.note_id IS NULL OR EXISTS (SELECT 1 FROM scarlett_knowledge_notes n WHERE n.org_id=a.org_id AND n.project_id=a.project_id AND n.instance_key=a.instance_key AND n.id=a.note_id AND n.page_id=a.page_id AND n.deleted_at IS NULL)) AND ($7::timestamptz IS NULL OR (a.created_at,a.id)<($7,$8)) ORDER BY a.created_at DESC,a.id DESC LIMIT $6")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(scope).bind(page_filter)
        .bind(sql_index(size + 1)?).bind(time).bind(after_id).bind(allowed).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge activity",cause))?;
    let next = (rows.len() > size).then(|| row_time_cursor(&rows[size - 1])).transpose()?;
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

pub(super) async fn sequence(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
    allowed: &[String],
) -> Response {
    match sequence_result(pool, tenant, id, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

fn push_type_filter<'a>(sql: &mut QueryBuilder<'a, Postgres>, filter: &'a SequenceTypeFilter) {
    sql.push(" AND (");
    if !filter.types.is_empty() {
        sql.push("type = ANY(");
        sql.push_bind(&filter.types);
        sql.push(")");
        if filter.untyped {
            sql.push(" OR ");
        }
    }
    if filter.untyped {
        sql.push("type IS NULL");
    }
    sql.push(")");
}

fn push_range(
    sql: &mut QueryBuilder<'_, Postgres>,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
) {
    if let Some(since) = since {
        sql.push(" AND occurred_at_ms >= ");
        sql.push_bind(epoch_millis(since));
    }
    if let Some(until) = until {
        sql.push(" AND occurred_at_ms < ");
        sql.push_bind(epoch_millis(until));
    }
}

fn push_sequence_cursor<'a>(
    sql: &mut QueryBuilder<'a, Postgres>,
    position: bool,
    ascending: bool,
    cursor: SequenceCursor,
) -> DbResult<()> {
    let column = if position { "position" } else { TIMELINE_KEY };
    match cursor {
        SequenceCursor::Timeline {
            occurred_at,
            id: cursor_id,
        } if !position => {
            sql.push(if ascending {
                " AND (occurred_at_ms IS NULL OR ("
            } else {
                " AND (occurred_at_ms IS NOT NULL AND ("
            });
            sql.push("occurred_at_ms,id)");
            sql.push(if ascending { " > (" } else { " < (" });
            sql.push_bind(occurred_at);
            sql.push(",");
            sql.push_bind(cursor_id);
            sql.push("))");
        }
        SequenceCursor::Position {
            position: cursor_position,
            id: cursor_id,
        } if position => {
            sql.push(if ascending {
                " AND (position IS NULL OR (position,id) > ("
            } else {
                " AND (position IS NOT NULL AND (position,id) < ("
            });
            sql.push_bind(cursor_position);
            sql.push(",");
            sql.push_bind(cursor_id);
            sql.push("))");
        }
        SequenceCursor::TimelineNull { id: cursor_id } if !position => {
            push_null_sequence_cursor(sql, column, ascending, cursor_id);
        }
        SequenceCursor::PositionNull { id: cursor_id } if position => {
            push_null_sequence_cursor(sql, column, ascending, cursor_id);
        }
        _ => return Err(error(StatusCode::BAD_REQUEST, "Invalid sequence cursor")),
    }
    Ok(())
}

fn push_null_sequence_cursor<'a>(
    sql: &mut QueryBuilder<'a, Postgres>,
    column: &str,
    ascending: bool,
    cursor_id: String,
) {
    sql.push(" AND ");
    if !ascending {
        sql.push("(");
        sql.push(column);
        sql.push(" IS NOT NULL OR (");
    }
    sql.push(column);
    sql.push(if ascending {
        " IS NULL AND id > "
    } else {
        " IS NULL AND id < "
    });
    sql.push_bind(cursor_id);
    if !ascending {
        sql.push("))");
    }
}

fn sequence_search_text() -> &'static str {
    "lower(concat_ws(E'\\n',NULLIF(title,''),NULLIF(body,''),COALESCE((SELECT string_agg(link.value->>'title',E'\\n') FROM jsonb_array_elements(CASE WHEN jsonb_typeof(links)='array' THEN links ELSE '[]'::jsonb END) AS link(value) WHERE jsonb_typeof(link.value->'title')='string' AND link.value->>'title'<>''),''),COALESCE((SELECT string_agg(element.value#>>'{}',E'\\n') FROM jsonb_each(CASE WHEN jsonb_typeof(properties)='object' THEN properties ELSE '{}'::jsonb END) AS property CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(property.value)='array' THEN property.value ELSE jsonb_build_array(property.value) END) AS element(value) WHERE jsonb_typeof(element.value)='string'),'')))"
}

type SequenceSearchCursor = (i32, bool, i64, bool, String, String);

async fn search_sequence<'a>(
    pool: &PgPool,
    tenant: &'a Tenant,
    id: &'a str,
    allowed: &'a [String],
    position: bool,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    filter: Option<&'a SequenceTypeFilter>,
    words: &'a [String],
    size: usize,
    after: Option<SequenceSearchCursor>,
) -> DbResult<Value> {
    if words.is_empty() {
        return Ok(json!({"items":[],"nextCursor":null}));
    }
    let text = sequence_search_text();
    let mut sql = QueryBuilder::new("WITH candidates AS (");
    sequence_query(&mut sql, tenant, id, allowed);
    sql.push(" AND deleted_at IS NULL");
    push_range(&mut sql, since, until);
    if let Some(filter) = filter {
        push_type_filter(&mut sql, filter);
    }
    sql.push(" AND (");
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            sql.push(" OR ");
        }
        sql.push("strpos(");
        sql.push(text);
        sql.push(",");
        sql.push_bind(word);
        sql.push(")>0");
    }
    sql.push(")), ranked AS (SELECT candidates.*,");
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            sql.push("+");
        }
        sql.push("CASE WHEN strpos(");
        sql.push(text);
        sql.push(",");
        sql.push_bind(word);
        sql.push(")>0 THEN -1 ELSE 0 END");
    }
    sql.push(" AS rank_score,");
    if position {
        sql.push("false AS date_missing,0::bigint AS reverse_date");
    } else {
        sql.push("occurred_at_ms IS NULL AS date_missing,-coalesce(occurred_at_ms,0) AS reverse_date");
    }
    sql.push(",position IS NULL AS position_missing,coalesce(position,'') AS position_key FROM candidates) SELECT * FROM ranked");
    if let Some((score, date_missing, time, position_missing, position_key, id)) = after {
        sql.push(" WHERE (rank_score,date_missing,reverse_date,position_missing,position_key,id) > (");
        sql.separated(",").push_bind(score).push_bind(date_missing).push_bind(time).push_bind(position_missing).push_bind(position_key).push_bind(id);
        sql.push(")");
    }
    sql.push(" ORDER BY rank_score,date_missing,reverse_date,position_missing,position_key,id LIMIT ");
    sql.push_bind(sql_index(size + 1)?);
    let rows = sql.build().fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge sequence", cause))?;
    let next = if rows.len() > size {
        let row = &rows[size - 1];
        let decode = |cause| decode_error("Knowledge row could not be decoded", cause);
        Some(json!([
            row.try_get::<i32, _>("rank_score").map_err(decode)?,
            row.try_get::<bool, _>("date_missing").map_err(decode)?,
            row.try_get::<i64, _>("reverse_date").map_err(decode)?,
            row.try_get::<bool, _>("position_missing").map_err(decode)?,
            string(row, "position_key")?, string(row, "id")?
        ]).to_string())
    } else { None };
    let items = rows.iter().take(size).map(item_json).collect::<DbResult<Vec<_>>>()?;
    Ok(json!({"items":items,"nextCursor":next}))
}

pub(super) async fn sequence_result(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    if first(params, "itemId").is_some() && params.len() > 1 {
        return Err(bad_query(
            "root",
            "Use itemId without other sequence query parameters",
        ));
    }
    let sequence = sqlx::query("SELECT s.* FROM scarlett_knowledge_sequences s JOIN scarlett_knowledge_pages p ON (p.org_id,p.project_id,p.instance_key,p.id)=(s.org_id,s.project_id,s.instance_key,s.page_id) WHERE s.org_id=$1 AND s.project_id=$2 AND s.instance_key=$3 AND s.page_id=$4 AND p.scope_id=ANY($5) AND p.deleted_at IS NULL AND p.merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(allowed).fetch_optional(pool).await
        .map_err(|cause|internal("Error reading Knowledge sequence",cause))?;
    let Some(sequence) = sequence else {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    };
    if let Some(item_id) = first(params, "itemId") {
        return sequence_item(pool, tenant, id, item_id, allowed).await;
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

    let ascending = match first(params, "order") {
        None => position,
        Some("asc") => true,
        Some("desc") => false,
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
    if let Some(query) = first(params, "q") {
        if query.is_empty() || query.chars().count() > 200 {
            return Err(bad_query("q", "Expected 1 to 200 characters"));
        }
        let words = search_words(query).map_err(|cause| error(StatusCode::BAD_REQUEST, cause.0))?;
        return search_sequence(
            pool,
            tenant,
            id,
            allowed,
            position,
            since,
            until,
            filter.as_ref(),
            &words,
            size,
            cursor::<SequenceSearchCursor>(params, "cursor")?,
        )
        .await;
    }
    sequence_page(pool, tenant, id, allowed, SequencePage {
        params, position, since, until, ascending, include_deleted, filter: filter.as_ref(), size,
    }).await
}

async fn sequence_item(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    item_id: &str,
    allowed: &[String],
) -> DbResult<Value> {
    if item_id.is_empty() || item_id.chars().count() > 256 {
        return Err(bad_query("itemId", "Expected 1 to 256 characters"));
    }
    let mut sql = QueryBuilder::new(String::new());
    sequence_query(&mut sql, tenant, id, allowed);
    sql.push(" AND i.deleted_at IS NULL AND i.id=").push_bind(item_id);
    let row = sql.build().fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge sequence", cause))?;
    let Some(row) = row else {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge item not found"));
    };
    Ok(json!({"items":[item_json(&row)?],"nextCursor":null}))
}

struct SequencePage<'a> {
    params: &'a Params,
    position: bool,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    ascending: bool,
    include_deleted: bool,
    filter: Option<&'a SequenceTypeFilter>,
    size: usize,
}

fn sequence_query<'a>(sql: &mut QueryBuilder<'a, Postgres>, tenant: &'a Tenant, id: &'a str, allowed: &'a [String]) {
    sql.push(concat!(
        "SELECT i.*, CASE WHEN i.stamp_scope_ids IS NOT NULL THEN ARRAY(",
        "SELECT stamp.id FROM unnest(i.stamp_scope_ids) WITH ORDINALITY stamp(id,ord) WHERE stamp.id=ANY($1) ORDER BY stamp.ord) END AS readable_stamps ",
        "FROM scarlett_knowledge_sequence_items i CROSS JOIN (SELECT "
    )).push_bind(allowed).push("::text[] AS scopes) scope_access WHERE i.org_id=").push_bind(&tenant.org)
        .push(" AND i.project_id=").push_bind(&tenant.project)
        .push(" AND i.instance_key=").push_bind(&tenant.key)
        .push(" AND i.sequence_id=").push_bind(id)
        .push(" AND EXISTS (SELECT 1 FROM scarlett_knowledge_pages home WHERE (home.org_id,home.project_id,home.instance_key,home.id)=(i.org_id,i.project_id,i.instance_key,i.sequence_id) AND home.scope_id=ANY(scope_access.scopes) AND home.deleted_at IS NULL AND home.merged_into IS NULL)")
        .push(" AND ").push(readable_item_page!("i", "scope_access.scopes"));
}

async fn sequence_page(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    allowed: &[String],
    query: SequencePage<'_>,
) -> DbResult<Value> {
    let SequencePage { params, position, since, until, ascending, include_deleted, filter, size } = query;
    let mut sql = QueryBuilder::new(String::new());
    sequence_query(&mut sql, tenant, id, allowed);
    if !include_deleted {
        sql.push(" AND deleted_at IS NULL");
    }
    push_range(&mut sql, since, until);
    if let Some(filter) = filter {
        push_type_filter(&mut sql, filter);
    }
    let cursor = first(params, "cursor")
        .filter(|value| !value.is_empty())
        .map(|value| {
            decode_sequence_cursor(value, position)
                .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid sequence cursor"))
        })
        .transpose()?;
    if let Some(cursor) = cursor {
        push_sequence_cursor(&mut sql, position, ascending, cursor)?;
    }
    sql.push(" ORDER BY ");
    sql.push(if position { "position" } else { TIMELINE_KEY });
    if ascending {
        sql.push(" ASC NULLS LAST,id ASC");
    } else {
        sql.push(" DESC NULLS FIRST,id DESC");
    }
    sql.push(" LIMIT ");
    sql.push_bind(sql_index(size.saturating_add(1))?);
    let rows = sql
        .build()
        .fetch_all(pool)
        .await
        .map_err(|cause| internal("Error reading Knowledge sequence", cause))?;
    let next = if rows.len() > size {
        let row = &rows[size - 1];
        let cursor_position = if position {
            optional_string(row, "position")?
        } else {
            None
        };
        Some(encode_sequence_cursor(
            sequence_occurred_at(row)?,
            cursor_position.as_deref(),
            position,
            &string(row, "id")?,
        ))
    } else {
        None
    };
    let items = rows
        .iter()
        .take(size)
        .map(item_json)
        .collect::<DbResult<Vec<_>>>()?;
    Ok(json!({"items":items,"nextCursor":next}))
}
