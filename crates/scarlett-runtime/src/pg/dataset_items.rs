use std::num::NonZeroUsize;

use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

pub const MAX_DATASET_ITEM_PAGE_SIZE: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct PinnedItem {
    pub item_id: String,
    pub dataset_version: i32,
    pub input: Value,
    pub ground_truth: Option<Value>,
    pub request_context: Option<Value>,
    pub metadata: Option<Value>,
    pub scorer_ids: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PinnedItemPage {
    pub items: Vec<PinnedItem>,
    pub next_cursor: Option<String>,
}

pub async fn list_items_at_version(
    pool: &PgPool,
    dataset_id: &str,
    version: i32,
    after_item_id: Option<&str>,
    limit: NonZeroUsize,
) -> Result<PinnedItemPage, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    list_items_at_version_on(&mut connection, dataset_id, version, after_item_id, limit).await
}

pub async fn list_items_at_version_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    dataset_id: &str,
    version: i32,
    after_item_id: Option<&str>,
    limit: NonZeroUsize,
) -> Result<PinnedItemPage, sqlx::Error> {
    list_items_at_version_on(transaction, dataset_id, version, after_item_id, limit).await
}

pub async fn list_items_at_version_on(
    connection: &mut PgConnection,
    dataset_id: &str,
    version: i32,
    after_item_id: Option<&str>,
    limit: NonZeroUsize,
) -> Result<PinnedItemPage, sqlx::Error> {
    let page_size = limit.get().min(MAX_DATASET_ITEM_PAGE_SIZE);
    let fetch_limit = match i64::try_from(page_size) {
        Ok(page_size) => page_size + 1,
        Err(_) => i64::MAX,
    };
    let rows =
        fetch_pinned_rows(connection, dataset_id, version, after_item_id, fetch_limit).await?;
    Ok(build_pinned_page(rows, page_size))
}

type PinnedRow = (
    String,
    i32,
    Value,
    Option<Value>,
    Option<Value>,
    Option<Value>,
    Option<Value>,
);

async fn fetch_pinned_rows(
    connection: &mut PgConnection,
    dataset_id: &str,
    version: i32,
    after_item_id: Option<&str>,
    fetch_limit: i64,
) -> Result<Vec<PinnedRow>, sqlx::Error> {
    sqlx::query_as::<_, PinnedRow>(
        r#"           SELECT item_id, dataset_version, input, ground_truth, request_context, metadata, scorer_ids
           FROM (
               SELECT DISTINCT ON (i.id COLLATE "C")
                   i.id AS item_id,
                   i."datasetVersion" AS dataset_version,
                   i.input,
                   i."groundTruth" AS ground_truth,
                   i."requestContext" AS request_context,
                   i.metadata,
                   i."scorerIds" AS scorer_ids
               FROM scarlett_dataset_items AS i
               WHERE i."datasetId" = $1
                 AND i."datasetVersion" <= $2
                 AND (i."validTo" IS NULL OR i."validTo" > $2)
                 AND NOT i."isDeleted"
                 AND ($3::text IS NULL OR i.id COLLATE "C" > $3::text COLLATE "C")
                 AND NOT EXISTS (
                     SELECT 1
                     FROM scarlett_dataset_items AS newer
                     WHERE newer."datasetId" = i."datasetId"
                       AND newer.id = i.id
                       AND newer."datasetVersion" > i."datasetVersion"
                       AND newer."datasetVersion" <= $2
                       AND (newer."validTo" IS NULL OR newer."validTo" > $2)
                       AND NOT newer."isDeleted"
                 )
               ORDER BY i.id COLLATE "C"
           ) AS pinned
           ORDER BY item_id COLLATE "C"
           LIMIT $4"#,
    )
    .bind(dataset_id)
    .bind(version)
    .bind(after_item_id)
    .bind(fetch_limit)
    .fetch_all(connection)
    .await
}

fn build_pinned_page(rows: Vec<PinnedRow>, page_size: usize) -> PinnedItemPage {
    let has_more = rows.len() > page_size;
    let mut items = Vec::with_capacity(rows.len().min(page_size));
    for (item_id, dataset_version, input, ground_truth, request_context, metadata, scorer_ids) in
        rows.into_iter().take(page_size)
    {
        items.push(PinnedItem {
            item_id,
            dataset_version,
            input,
            ground_truth,
            request_context,
            metadata,
            scorer_ids,
        });
    }
    let next_cursor = if has_more {
        items.last().map(|item| item.item_id.clone())
    } else {
        None
    };
    PinnedItemPage { items, next_cursor }
}
