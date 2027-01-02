use std::time::Duration;

use serde_json::{Value, json};

use super::test_db::{database, scope, store};
use super::{RunApiError, InsightsStore, Page, SaveQueryInput};

#[tokio::test]
async fn postgres_store_enforces_project_isolation() {
    let pool = database().await;
    let store = store(&pool);
    let scope_a = scope(1);
    let scope_b = scope(2);
    let created = store
        .save_query(
            &scope_a,
            SaveQueryInput {
                name: "A".into(),
                sql: "SELECT 1".into(),
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .get_query(&scope_b, &created.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .list_queries(&scope_b, Page::default())
            .await
            .unwrap()
            .data
            .is_empty()
    );
    assert!(!store.delete_query(&scope_b, &created.id).await.unwrap());
    assert!(
        store
            .update_query(
                &scope_b,
                &created.id,
                SaveQueryInput {
                    name: "B".into(),
                    sql: "SELECT 2".into()
                }
            )
            .await
            .unwrap()
            .is_none()
    );
    let fetched = store
        .get_query(&scope_a, &created.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fetched.name, "A");
    assert!(store.delete_query(&scope_a, &created.id).await.unwrap());
    assert!(!store.delete_query(&scope_a, &created.id).await.unwrap());
}

#[tokio::test]
async fn postgres_execute_refuses_writes_unprotected_relations_and_caps_rows() {
    let pool = database().await;
    sqlx::query("CREATE TABLE IF NOT EXISTS public.fb15_no_rls (value int)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("GRANT SELECT ON public.fb15_no_rls TO scarlett_insights_reader")
        .execute(&pool)
        .await
        .unwrap();
    let store = store(&pool).with_limits(Duration::from_secs(10), 2);
    let project = scope(3);
    for index in 0..3 {
        store
            .save_query(
                &project,
                SaveQueryInput {
                    name: format!("Q{index}"),
                    sql: "SELECT 1".into(),
                },
            )
            .await
            .unwrap();
    }
    let write = store
        .execute(&project, "DELETE FROM scarlett_api_saved_queries")
        .await
        .unwrap_err();
    assert!(matches!(write, RunApiError::QueryFailed(_)));
    let unprotected = store
        .execute(&project, "SELECT value FROM fb15_no_rls")
        .await
        .unwrap_err();
    assert!(matches!(unprotected, RunApiError::QueryRejected(_)));
    let multi = store
        .execute(&project, "SELECT 1; SELECT 2")
        .await
        .unwrap_err();
    assert!(matches!(multi, RunApiError::QueryFailed(_)));
    let capped = store
        .execute(&project, "SELECT id FROM scarlett_api_saved_queries")
        .await
        .unwrap();
    assert_eq!(capped.row_count, 2);
    assert_eq!(capped.rows.len(), 2);
    let other = store
        .execute(&scope(4), "SELECT id FROM scarlett_api_saved_queries")
        .await
        .unwrap();
    assert_eq!(other.row_count, 0);
    store
        .record_history(
            &project,
            "SELECT id FROM scarlett_api_saved_queries",
            &capped,
        )
        .await
        .unwrap();
    let history = store.list_history(&project, Page::default()).await.unwrap();
    assert_eq!(history.data[0].row_count, 2);
    assert!(
        store
            .list_history(&scope(4), Page::default())
            .await
            .unwrap()
            .data
            .is_empty()
    );
    sqlx::query("DROP TABLE public.fb15_no_rls")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn postgres_execute_decodes_scalars_and_empty_results() {
    let pool = database().await;
    let store = store(&pool);
    let project = scope(5);
    let result = store.execute(&project, "SELECT true AS flag, 42::int8 AS n, 1.5::float8 AS f, 'x'::text AS s, NULL::text AS missing, '550e8400-e29b-41d4-a716-446655440000'::uuid AS id WHERE false").await.unwrap();
    assert_eq!(result.row_count, 0);
    assert_eq!(result.columns, vec!["flag", "n", "f", "s", "missing", "id"]);
    let result = store.execute(&project, "SELECT true AS flag, 42::int8 AS n, 1.5::float8 AS f, 'x'::text AS s, NULL::text AS missing, '550e8400-e29b-41d4-a716-446655440000'::uuid AS id").await.unwrap();
    assert_eq!(result.rows[0][0], json!(true));
    assert_eq!(result.rows[0][1], json!(42));
    assert_eq!(result.rows[0][2], json!(1.5));
    assert_eq!(result.rows[0][3], json!("x"));
    assert_eq!(result.rows[0][4], Value::Null);
    assert_eq!(
        result.rows[0][5],
        json!("550e8400-e29b-41d4-a716-446655440000")
    );
}
