use std::{error::Error, num::NonZeroUsize};

use scarlett_runtime::pg::dataset_items::{
    MAX_DATASET_ITEM_PAGE_SIZE, list_items_at_version, list_items_at_version_in_transaction,
};
use serde_json::{Value, json};
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

const FIXTURE: &str = include_str!("fixtures/dataset_items.sql");

async fn add_revision(
    pool: &PgPool,
    id: &str,
    version: i32,
    input: Value,
    ground_truth: Value,
    request_context: Value,
    metadata: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE public.scarlett_dataset_items SET "validTo" = $2
           WHERE id = $1 AND "datasetId" = 'ds' AND "validTo" IS NULL"#,
    )
    .bind(id)
    .bind(version)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_dataset_items
           (id, "datasetId", "datasetVersion", "validTo", input, "groundTruth", "requestContext", metadata)
           VALUES ($1, 'ds', $2, NULL, $3, $4, $5, $6)"#,
    )
    .bind(id)
    .bind(version)
    .bind(input)
    .bind(ground_truth)
    .bind(request_context)
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn pinned_dataset_enumeration_is_stable_across_edits_and_reconnect()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database(FIXTURE, |pool| async move {
        let connection_options = (*pool.connect_options()).clone();
        let limit = NonZeroUsize::new(1).ok_or("non-zero page limit")?;
        let first = list_items_at_version(&pool, "ds", 1, None, limit).await?;
        assert_eq!(first.items.len(), 1);
        assert_eq!(first.items[0].item_id, "alpha");
        assert_eq!(first.items[0].dataset_version, 1);
        assert_eq!(first.items[0].scorer_ids, Some(json!(["accuracy"])));
        assert_eq!(first.items[0].input, json!({"prompt":"alpha-v1"}));
        assert_eq!(first.items[0].ground_truth, Some(json!({"answer":"alpha"})));
        assert_eq!(first.items[0].request_context, Some(json!({"actor":"fixture"})));
        assert_eq!(first.items[0].metadata, Some(json!({"tag":"alpha"})));
        assert_eq!(first.next_cursor.as_deref(), Some("alpha"));

        add_revision(
            &pool,
            "beta",
            2,
            json!({"prompt":"beta-v2"}),
            json!({"answer":"beta-v2"}),
            json!({"actor":"edited"}),
            json!({"tag":"beta-v2"}),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_dataset_items
               (id, "datasetId", "datasetVersion", input, "groundTruth", "requestContext", metadata)
               VALUES ('gamma', 'ds', 3, '{"prompt":"gamma-v3"}', '{"answer":"gamma"}', '{"actor":"published"}', '{"tag":"gamma"}')"#,
        )
        .execute(&pool)
        .await?;
        pool.close().await;

        let restarted_pool = PgPool::connect_with(connection_options).await?;
        let second = list_items_at_version(
            &restarted_pool,
            "ds",
            1,
            first.next_cursor.as_deref(),
            limit,
        )
        .await?;
        assert_eq!(second.items.len(), 1);
        assert_eq!(second.items[0].item_id, "beta");
        assert_eq!(second.items[0].dataset_version, 1);
        assert_eq!(second.items[0].input, json!({"prompt":"beta-v1"}));
        assert_eq!(second.items[0].ground_truth, Some(json!({"answer":"beta-v1"})));
        assert_eq!(second.items[0].request_context, Some(json!({"actor":"fixture"})));
        assert_eq!(second.items[0].metadata, Some(json!({"tag":"beta-v1"})));
        assert_eq!(second.next_cursor, None);

        let mut transaction = restarted_pool.begin().await?;
        let current = list_items_at_version_in_transaction(
            &mut transaction,
            "ds",
            3,
            None,
            limit,
        )
        .await?;
        assert_eq!(current.items[0].item_id, "alpha");
        let current = list_items_at_version_in_transaction(
            &mut transaction,
            "ds",
            3,
            current.next_cursor.as_deref(),
            limit,
        )
        .await?;
        assert_eq!(current.items[0].item_id, "beta");
        assert_eq!(current.items[0].dataset_version, 2);
        assert_eq!(current.items[0].input, json!({"prompt":"beta-v2"}));
        assert_eq!(current.next_cursor.as_deref(), Some("beta"));
        transaction.rollback().await?;

        let current = list_items_at_version(&restarted_pool, "ds", 3, None, limit).await?;
        assert_eq!(current.items[0].item_id, "alpha");
        assert_eq!(current.items[0].dataset_version, 1);
        assert_eq!(current.next_cursor.as_deref(), Some("alpha"));
        let current = list_items_at_version(
            &restarted_pool,
            "ds",
            3,
            current.next_cursor.as_deref(),
            limit,
        )
        .await?;
        assert_eq!(current.items[0].item_id, "beta");
        assert_eq!(current.items[0].dataset_version, 2);
        assert_eq!(current.items[0].input, json!({"prompt":"beta-v2"}));
        assert_eq!(current.next_cursor.as_deref(), Some("beta"));
        let current = list_items_at_version(
            &restarted_pool,
            "ds",
            3,
            current.next_cursor.as_deref(),
            limit,
        )
        .await?;
        assert_eq!(current.items[0].item_id, "gamma");
        assert_eq!(current.items[0].dataset_version, 3);
        assert_eq!(current.next_cursor, None);

        sqlx::query(
            r#"INSERT INTO public.scarlett_dataset_items
               (id, "datasetId", "datasetVersion", input)
               SELECT 'capped-' || lpad(n::text, 3, '0'), 'cap-ds', 3, jsonb_build_object('n', n)
               FROM generate_series(1, 257) AS n"#,
        )
        .execute(&restarted_pool)
        .await?;
        let oversized = NonZeroUsize::new(MAX_DATASET_ITEM_PAGE_SIZE + 1)
            .ok_or("page limit")?;
        let capped = list_items_at_version(&restarted_pool, "cap-ds", 3, None, oversized).await?;
        assert_eq!(capped.items.len(), MAX_DATASET_ITEM_PAGE_SIZE);
        assert_eq!(capped.next_cursor.as_deref(), Some("capped-256"));
        let remainder = list_items_at_version(
            &restarted_pool,
            "cap-ds",
            3,
            capped.next_cursor.as_deref(),
            oversized,
        )
        .await?;
        assert_eq!(remainder.items.len(), 1);
        assert_eq!(remainder.items[0].item_id, "capped-257");
        assert_eq!(remainder.next_cursor, None);
        restarted_pool.close().await;
        Ok(())
    })
    .await
}
