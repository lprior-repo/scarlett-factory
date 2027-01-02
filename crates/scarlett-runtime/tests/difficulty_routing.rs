use scarlett_runtime::pg::difficulty_routing::{work_item_difficulty, Difficulty};
use sqlx::PgPool;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn difficulty_lookup_does_not_leak_between_projects(pool: PgPool) {
    sqlx::raw_sql("CREATE TABLE factory_board_items (org_id text NOT NULL, factory_project_id text NOT NULL, work_item_id text NOT NULL, metadata jsonb); INSERT INTO factory_board_items VALUES ('org','one','item','{\"difficulty\":\"routine\"}'), ('org','two','item','{\"difficulty\":\"hard\"}');")
        .execute(&pool).await.unwrap();
    assert_eq!(work_item_difficulty(&pool, "org", "one", "item").await.unwrap(), Some(Difficulty::Routine));
    assert_eq!(work_item_difficulty(&pool, "org", "two", "item").await.unwrap(), Some(Difficulty::Hard));
    assert_eq!(work_item_difficulty(&pool, "other", "two", "item").await.unwrap(), None);
}
