use super::{
    common::*,
    reads::{Link, all_links, all_pages, labelled_page, link, page_by_id},
};
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};

struct LinkEnd {
    page_id: String,
    item_id: Option<String>,
}

pub(super) fn end_cmp(left: &LinkEnd, right: &LinkEnd) -> std::cmp::Ordering {
    left.page_id.cmp(&right.page_id).then_with(|| {
        match (left.item_id.as_deref(), right.item_id.as_deref()) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(left), Some(right)) => left.cmp(right),
        }
    })
}

pub(super) fn end_json(end: &LinkEnd) -> Value {
    json!({"pageId":end.page_id,"itemId":end.item_id})
}

#[derive(Clone)]
struct ItemEdge {
    from: LinkEnd,
    to: LinkEnd,
    count: i32,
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
    let sequence=sqlx::query("SELECT 1 FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).fetch_optional(pool).await
        .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
    if sequence.is_none() {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge sequence not found"));
    }
    let item_rows=sqlx::query("SELECT * FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=ANY($5) AND deleted_at IS NULL ORDER BY id LIMIT 20")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(&ids).fetch_all(pool).await
        .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
    let live_items: HashSet<String> = item_rows
        .iter()
        .map(|row| string(row, "id"))
        .collect::<DbResult<_>>()?;
    let pages = all_pages(pool, tenant).await?;
    let live_pages: HashMap<String, Page> = pages
        .into_iter()
        .map(|page| (page.id.clone(), page))
        .collect();
    let links = all_links(pool, tenant).await?;
    let requested_set: HashSet<String> = ids.iter().cloned().collect();
    let mut response_items = Vec::new();
    let mut other_pages = HashSet::new();
    let mut end_items = Vec::new();
    let mut end_seen = HashSet::new();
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
        for link in &links {
            let Some(link_target) = &link.target_page else {
                continue;
            };
            if !live_pages.contains_key(&link.source_page) || !live_pages.contains_key(link_target)
            {
                continue;
            }
            let from = LinkEnd {
                page_id: link.source_page.clone(),
                item_id: link.source_item.clone(),
            };
            let to = LinkEnd {
                page_id: link_target.clone(),
                item_id: link.target_item.clone(),
            };
            let is_in = to == target;
            let is_out = from == target;
            if !is_in && !is_out {
                continue;
            }
            if from.page_id == id
                && from
                    .item_id
                    .as_ref()
                    .is_some_and(|item| requested_set.contains(item))
                && from != target
            {
                continue;
            }
            if to.page_id == id
                && to
                    .item_id
                    .as_ref()
                    .is_some_and(|item| requested_set.contains(item))
                && to != target
            {
                continue;
            }
            let list = if is_in { &mut incoming } else { &mut outgoing };
            if let Some(existing) = list
                .iter_mut()
                .find(|edge| edge.from == from && edge.to == to)
            {
                existing.count += link.count;
            } else {
                list.push(ItemEdge {
                    from: from.clone(),
                    to: to.clone(),
                    count: link.count,
                });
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
                    let key = (other.page_id.clone(), end_item.clone());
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
        if let Some(page) = live_pages.get(&page_id) {
            page_values.push(labelled_page(pool, tenant, page).await?);
        }
    }
    page_values.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    let end_items = if end_items.len() > 40 {
        end_items[..40].to_vec()
    } else {
        end_items
    };
    let mut titles = Vec::new();
    for (page_id, item_id) in end_items {
        let row=sqlx::query("SELECT title,type FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5 AND deleted_at IS NULL")
            .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(&page_id).bind(&item_id).fetch_optional(pool).await
            .map_err(|cause|internal("Error reading Knowledge item links",cause))?;
        if let Some(row) = row {
            if live_pages.contains_key(&page_id) {
                titles.push(json!({"pageId":page_id,"itemId":item_id,"title":optional_string(&row,"title")?,"type":optional_string(&row,"type")?}));
            }
        }
    }
    Ok(json!({"items":response_items,"pages":page_values,"endItems":titles}))
}
