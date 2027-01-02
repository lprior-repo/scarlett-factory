use super::{
    common::*,
    reads::{labelled_page, page_by_id},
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
) -> Response {
    match item_links_result(pool, tenant, id, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

pub(super) async fn item_links_result(
    pool: &PgPool,
    tenant: &Tenant,
    id: &str,
    params: &Params,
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
    if page_by_id(pool, tenant, id).await?.is_none() {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    }
    let sequence = sqlx::query("SELECT 1 FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id)
        .fetch_optional(pool).await
        .map_err(|cause| internal("Error reading Knowledge item links", cause))?;
    if sequence.is_none() {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    }
    let item_rows = sqlx::query("SELECT id FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=ANY($5) AND deleted_at IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(&ids)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge item links", cause))?;
    let live_items: HashSet<String> = item_rows
        .iter()
        .map(|row| string(row, "id"))
        .collect::<DbResult<_>>()?;
    let link_rows = sqlx::query("SELECT l.source_page_id,l.source_item_id,l.to_page_id,l.to_item_id,l.count::bigint AS count FROM scarlett_knowledge_links l WHERE l.org_id=$1 AND l.project_id=$2 AND l.instance_key=$3 AND l.to_page_id IS NOT NULL AND (l.source_item_id=ANY($4) OR l.to_item_id=ANY($4)) AND EXISTS(SELECT 1 FROM scarlett_knowledge_pages s WHERE s.org_id=l.org_id AND s.project_id=l.project_id AND s.instance_key=l.instance_key AND s.id=l.source_page_id AND s.deleted_at IS NULL AND s.merged_into IS NULL) AND EXISTS(SELECT 1 FROM scarlett_knowledge_pages t WHERE t.org_id=l.org_id AND t.project_id=l.project_id AND t.instance_key=l.instance_key AND t.id=l.to_page_id AND t.deleted_at IS NULL AND t.merged_into IS NULL)")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&ids)
        .fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge item links", cause))?;
    let requested_set: HashSet<String> = ids.iter().cloned().collect();
    let mut response_items = Vec::new();
    let mut other_pages = HashSet::new();
    let mut end_items = Vec::new();
    let mut end_seen = HashSet::new();
    let mut edges = Vec::new();
    for row in &link_rows {
        let target_page = optional_string(row, "to_page_id")?;
        let Some(target_page) = target_page else {
            continue;
        };
        edges.push(ItemEdge {
            from: LinkEnd {
                page_id: string(row, "source_page_id")?,
                item_id: optional_string(row, "source_item_id")?,
            },
            to: LinkEnd {
                page_id: target_page,
                item_id: optional_string(row, "to_item_id")?,
            },
            count: row
                .try_get("count")
                .map_err(|cause| decode_error("Knowledge row could not be decoded", cause))?,
        });
    }
    for item_id in ids {
        if !live_items.contains(&item_id) {
            continue;
        }
        let target = LinkEnd {
            page_id: id.to_owned(),
            item_id: Some(item_id.clone()),
        };
        let mut incoming: Vec<ItemEdge> = Vec::new();
        let mut outgoing: Vec<ItemEdge> = Vec::new();
        for edge in &edges {
            let is_in = edge.to == target;
            let is_out = edge.from == target;
            if !is_in && !is_out {
                continue;
            }
            let list = if is_in { &mut incoming } else { &mut outgoing };
            if let Some(existing) = list
                .iter_mut()
                .find(|existing| existing.from == edge.from && existing.to == edge.to)
            {
                existing.count += edge.count;
            } else {
                list.push(edge.clone());
            }
        }
        let mut direction = |mut edges: Vec<ItemEdge>, incoming: bool| {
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
                    if other.page_id == id && requested_set.contains(&end_item) {
                        continue;
                    }
                    let key = (other.page_id.clone(), end_item);
                    if end_seen.insert(key.clone()) {
                        end_items.push(key);
                    }
                }
            }
            json!({"edges":edges.iter().map(|edge|json!({"from":end_json(&edge.from),"to":end_json(&edge.to),"count":edge.count})).collect::<Vec<_>>(),"more":more})
        };
        response_items.push(
            json!({"itemId":item_id,"in":direction(incoming,true),"out":direction(outgoing,false)}),
        );
    }
    let mut page_values = Vec::new();
    for page_id in other_pages {
        if let Some(page) = page_by_id(pool, tenant, &page_id).await? {
            page_values.push(labelled_page(pool, tenant, &page).await?);
        }
    }
    page_values.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    end_items.truncate(40);
    let mut titles = Vec::new();
    for (page_id, item_id) in end_items {
        if page_by_id(pool, tenant, &page_id).await?.is_none() {
            continue;
        }
        let row=sqlx::query("SELECT title,type FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5 AND deleted_at IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page_id).bind(&item_id).fetch_optional(pool).await
            .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
        if let Some(row) = row {
            titles.push(json!({"pageId":page_id,"itemId":item_id,"title":optional_string(&row,"title")?,"type":optional_string(&row,"type")?}));
        }
    }
    Ok(json!({"items":response_items,"pages":page_values,"endItems":titles}))
}
