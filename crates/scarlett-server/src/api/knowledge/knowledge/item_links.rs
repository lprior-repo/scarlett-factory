use super::{
    common::*,
    graph_access::{readable_item_page, readable_link_item},
    reads::scoped_page_value,
};
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LinkEnd {
    page_id: String,
    item_id: Option<String>,
}

fn end_cmp(left: &LinkEnd, right: &LinkEnd) -> std::cmp::Ordering {
    left.page_id.cmp(&right.page_id).then_with(|| {
        match (left.item_id.as_deref(), right.item_id.as_deref()) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(left), Some(right)) => left.cmp(right),
        }
    })
}

#[derive(Clone)]
struct ItemEdge {
    from: LinkEnd,
    to: LinkEnd,
    count: i64,
}

fn end_json(end: &LinkEnd) -> Value {
    json!({"pageId":end.page_id,"itemId":end.item_id})
}

pub(super) async fn item_links(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
    allowed: &[String],
) -> Response {
    match item_links_result(pool, tenant, id, params, allowed).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn item_links_result(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
    allowed: &[String],
) -> DbResult<Value> {
    let requested = identifiers(params, "itemId", 20)?;
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for item in requested {
        if seen.insert(item.clone()) {
            ids.push(item);
        }
    }
    let total_limit = limit(params, "limit", 100)?;
    let share = (total_limit / ids.len()).max(1);
    let sequence = sqlx::query("SELECT 1 FROM scarlett_knowledge_sequences s JOIN scarlett_knowledge_pages p ON (p.org_id,p.project_id,p.instance_key,p.id)=(s.org_id,s.project_id,s.instance_key,s.page_id) WHERE s.org_id=$1 AND s.project_id=$2 AND s.instance_key=$3 AND s.page_id=$4 AND p.scope_id=ANY($5) AND p.deleted_at IS NULL AND p.merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(allowed)
        .fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge item links", cause))?;
    if sequence.is_none() {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    }
    let item_rows = sqlx::query(concat!("SELECT i.id FROM scarlett_knowledge_sequence_items i WHERE i.org_id=$1 AND i.project_id=$2 AND i.instance_key=$3 AND i.sequence_id=$4 AND i.id=ANY($5) AND i.deleted_at IS NULL AND ", readable_item_page!("i", "$6")))
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(&ids).bind(allowed)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge item links", cause))?;
    let live_items: HashSet<String> = item_rows.iter().map(|row| string(row, "id")).collect::<DbResult<_>>()?;
    let live_ids: Vec<&str> = ids.iter().map(String::as_str).filter(|item| live_items.contains(*item)).collect();
    let link_rows = item_link_rows(pool, tenant, id, live_ids, share, params, allowed).await?;
    render_item_links(pool, tenant, id, allowed, ids, live_items, share, &link_rows).await
}

async fn item_link_rows(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    live_ids: Vec<&str>,
    share: usize,
    params: &Params,
    allowed: &[String],
) -> DbResult<Vec<sqlx::postgres::PgRow>> {
    let after = cursor::<(String, bool, String, String)>(params, "cursor")?;
    let (after_item, direction, after_page, after_end) = after.map_or((None, None, None, None), |(item, direction, page, end)| (Some(item), Some(direction), Some(page), Some(end)));
sqlx::query(concat!(
        "SELECT requested.item, side.incoming, edge.*
         FROM unnest($5::text[]) AS requested(item)
         CROSS JOIN (VALUES (true), (false)) AS side(incoming)
         CROSS JOIN LATERAL (
             SELECT p.id AS other_page,
                    CASE WHEN side.incoming THEN l.source_item_id ELSE l.to_item_id END AS other_item,
                    SUM(l.count)::bigint AS count
             FROM scarlett_knowledge_links l
             JOIN scarlett_knowledge_pages p ON p.org_id=l.org_id AND p.project_id=l.project_id
                 AND p.instance_key=l.instance_key AND p.scope_id=ANY($11) AND p.deleted_at IS NULL AND p.merged_into IS NULL
                 AND p.id=CASE WHEN side.incoming THEN l.source_page_id ELSE l.to_page_id END
             WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3
                 AND ((side.incoming AND l.to_page_id=$4 AND l.to_item_id=requested.item)
                      OR (NOT side.incoming AND l.source_page_id=$4 AND l.source_item_id=requested.item))
                 AND ", readable_link_item!("l", "source_page_id", "source_item_id", "$11"),
                 " AND ", readable_link_item!("l", "to_page_id", "to_item_id", "$11"),
                 " AND (requested.item IS DISTINCT FROM $6 OR side.incoming IS DISTINCT FROM $7
                      OR (p.id COLLATE \"C\",coalesce(CASE WHEN side.incoming THEN l.source_item_id ELSE l.to_item_id END,'') COLLATE \"C\")>($8,$9))
             GROUP BY p.id,CASE WHEN side.incoming THEN l.source_item_id ELSE l.to_item_id END
             ORDER BY p.id COLLATE \"C\",coalesce(CASE WHEN side.incoming THEN l.source_item_id ELSE l.to_item_id END,'') COLLATE \"C\"
             LIMIT $10
         ) edge"
    )).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(live_ids)
        .bind(after_item).bind(direction).bind(after_page).bind(after_end).bind(sql_index(share + 1)?).bind(allowed)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge item links", cause))

}

async fn render_item_links(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    allowed: &[String],
    ids: Vec<String>,
    live_items: HashSet<String>,
    share: usize,
    link_rows: &[sqlx::postgres::PgRow],
) -> DbResult<Value> {
    let edges = decode_edges(id, link_rows)?;
    let (response_items, other_pages, mut end_items) = item_link_payload(id, &ids, &live_items, share, &edges);
    let other_ids = other_pages.into_iter().collect::<Vec<_>>();
    let mut page_values = Vec::new();
    for page in super::graph_access::readable_pages(pool, tenant, &other_ids, allowed).await?.into_values() {
        page_values.push(scoped_page_value(pool, tenant, &page, allowed).await?);
    }
    page_values.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    end_items.truncate(40);
    let titles = item_titles(pool, tenant, end_items, allowed).await?;
    Ok(json!({"items":response_items,"pages":page_values,"endItems":titles}))
}

fn decode_edges(id: &str, rows: &[sqlx::postgres::PgRow]) -> DbResult<Vec<(bool, ItemEdge)>> {
    rows.iter().map(|row| {
        let incoming = row.try_get::<bool, _>("incoming")
            .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        let target = LinkEnd { page_id: id.to_owned(), item_id: Some(string(row, "item")?) };
        let other = LinkEnd { page_id: string(row, "other_page")?, item_id: optional_string(row, "other_item")? };
        let (from, to) = if incoming { (other, target) } else { (target, other) };
        let count = row.try_get("count").map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?;
        Ok((incoming, ItemEdge { from, to, count }))
    }).collect()
}

type ItemLinkPayload = (Vec<Value>, HashSet<String>, Vec<(String, String)>);

fn item_link_payload(
    id: &str,
    ids: &[String],
    live_items: &HashSet<String>,
    share: usize,
    edges: &[(bool, ItemEdge)],
) -> ItemLinkPayload {
    let requested_set: HashSet<&str> = ids.iter().filter(|id| live_items.contains(*id)).map(String::as_str).collect();
    let mut response_items = Vec::new();
    let mut other_pages = HashSet::new();
    let mut end_items = Vec::new();
    let mut end_seen = HashSet::new();
    for item_id in ids.iter().filter(|item| live_items.contains(*item)) {
        let target = LinkEnd { page_id: id.to_owned(), item_id: Some(item_id.clone()) };
        let mut incoming = Vec::new();
        let mut outgoing = Vec::new();
        for (is_in, edge) in edges {
            if *is_in && edge.to == target {
                incoming.push(edge);
            } else if !*is_in && edge.from == target {
                outgoing.push(edge);
            }
        }
        let mut direction = |mut edges: Vec<&ItemEdge>, incoming: bool| {
            edges.sort_by(|left, right| {
                if incoming {
                    end_cmp(&left.from, &right.from)
                } else {
                    end_cmp(&left.to, &right.to)
                }
            });
            let more = edges.len() > share;
            edges.truncate(share);
            for edge in &edges {
                let other = if incoming { &edge.from } else { &edge.to };
                if other.page_id != id {
                    other_pages.insert(other.page_id.clone());
                }
                if let Some(end_item) = other.item_id.clone() {
                    if other.page_id == id && requested_set.contains(end_item.as_str()) {
                        continue;
                    }
                    let key = (other.page_id.clone(), end_item);
                    if end_seen.insert(key.clone()) {
                        end_items.push(key);
                    }
                }
            }
            let mut result = json!({"edges":edges.iter().map(|edge|json!({"from":end_json(&edge.from),"to":end_json(&edge.to),"count":edge.count})).collect::<Vec<_>>(),"more":more});
            if more {
                if let Some(last) = edges.last() {
                    let other = if incoming { &last.from } else { &last.to };
                    result["nextCursor"] = json!(json!([item_id, incoming, other.page_id, other.item_id.as_deref().unwrap_or("")]).to_string());
                }
            }
            result
        };
        response_items.push(
            json!({"itemId":item_id,"in":direction(incoming,true),"out":direction(outgoing,false)}),
        );
    }
    (response_items, other_pages, end_items)
}

async fn item_titles(
    pool: &PgPool,
    tenant: &Tenant,
    end_items: Vec<(String, String)>,
    allowed: &[String],
) -> DbResult<Vec<Value>> {
    let mut titles = Vec::new();
    for (page_id, item_id) in end_items {
        let row = sqlx::query(concat!(
            "SELECT i.title,i.type FROM scarlett_knowledge_sequence_items i JOIN scarlett_knowledge_pages p ON (p.org_id,p.project_id,p.instance_key,p.id)=(i.org_id,i.project_id,i.instance_key,i.sequence_id) ",
            "WHERE i.org_id=$1 AND i.project_id=$2 AND i.instance_key=$3 AND i.sequence_id=$4 AND i.id=$5 AND i.deleted_at IS NULL AND p.scope_id=ANY($6) AND p.deleted_at IS NULL AND p.merged_into IS NULL AND ",
            readable_item_page!("i", "$6")
        )).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page_id).bind(&item_id).bind(allowed).fetch_optional(pool).await
            .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
        if let Some(row) = row {
            titles.push(json!({"pageId":page_id,"itemId":item_id,"title":optional_string(&row,"title")?,"type":optional_string(&row,"type")?}));
        }
    }
    Ok(titles)
}
