#[allow(dead_code)]
#[path = "../pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_runtime::{
    dispatcher::pending_store::PgPendingStartStore,
    run_start::pending_start::{PendingStart, PendingStartStore},
};
use serde_json::json;

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn assigned_role_requires_the_current_project_session() -> Result<(), Box<dyn std::error::Error>> {
    factory_schema::with_factory_pool("role", |pool, _| async move {
        sqlx::raw_sql("CREATE TABLE factory_run_bindings (id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, work_item_id text NOT NULL, role text NOT NULL, thread_id text NOT NULL, resource_id text NOT NULL, session_id text NOT NULL, status text NOT NULL); CREATE TABLE factory_board_items (id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, work_item_id text NOT NULL, sessions jsonb NOT NULL); CREATE TABLE factory_work_items (id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, title text);").execute(&pool).await?;
        let binding_id = "10000000-0000-4000-8000-000000000001";
        let card_id = "10000000-0000-4000-8000-000000000002";
        sqlx::query("INSERT INTO factory_run_bindings VALUES ($1::uuid, 'org', 'project', $2, 'review', 'thread', 'resource', 'review-session', 'active')")
            .bind(binding_id).bind(card_id).execute(&pool).await?;
        sqlx::query("INSERT INTO factory_board_items VALUES ($1::uuid, 'org', 'project', $1::uuid::text, $2)")
            .bind(card_id).bind(json!({"review":{"sessionId":"review-session","startedBy":"owner"},"implement":{"sessionId":"implement-session","startedBy":"other"}})).execute(&pool).await?;
        let mut store = PgPendingStartStore { pool: pool.clone(), owner_id: "worker".into() };
        let mut record = PendingStart { id: "start".into(), org_id: "org".into(), factory_project_id: "project".into(), binding_id: binding_id.into(), message: Some("work".into()), kickoff_key: "key".into(), attempts: 1 };
        let active = store.active_binding(&record).await?.ok_or("assigned session missing")?;
        assert_eq!(active.role, "review");
        assert_eq!(active.run.session_id, "review-session");
        assert_eq!(active.started_by.as_deref(), Some("owner"));
        record.factory_project_id = "other".into();
        assert!(store.active_binding(&record).await?.is_none());
        record.factory_project_id = "project".into();
        sqlx::query("UPDATE factory_board_items SET sessions=$2 WHERE id=$1::uuid AND factory_project_id='project'")
            .bind(card_id).bind(json!({"review":{"sessionId":"replacement","startedBy":"owner"}})).execute(&pool).await?;
        assert!(store.active_binding(&record).await?.is_none());
        sqlx::query("DELETE FROM factory_board_items WHERE id=$1::uuid AND factory_project_id='project'").bind(card_id).execute(&pool).await?;
        assert!(store.active_binding(&record).await?.is_none());
        Ok(())
    }).await
}
