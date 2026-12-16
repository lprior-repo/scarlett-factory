use super::*;
use mastra_pg::agent_turn_admission::{AdmissionRequest, admit_turn};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_schema_install_serializes_and_reinstall_is_idempotent()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "schema-install";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // Eight concurrent installs must serialize on the transaction-scoped
        // advisory lock and all report success; none may deadlock or trip on
        // the second CREATE TABLE IF NOT EXISTS / trigger pass.
        tokio::try_join!(
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
            ensure_admission_schema(&pool),
        )?;

        // A sequential re-install after the concurrent storm stays idempotent.
        ensure_admission_schema(&pool).await?;

        // The schema survived the storm: the guard and the unique indexes are
        // live, and a fresh admission still lands at sequence 1.
        let admitted = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"turn": 1}),
                retry_key: None,
            },
        )
        .await?;
        let AdmissionReceipt::Admitted(row) = admitted else {
            return Err(io::Error::other(format!("expected Admitted, got {admitted:?}")).into());
        };
        assert_eq!(row.seq, 1);
        assert_eq!(row.resource_id, RESOURCE);

        // The transfer guard created by the trigger is present and blocks a
        // live queue, proving the post-install schema is functionally intact.
        let blocked = sqlx::query(r#"UPDATE mastra_threads SET "resourceId" = $2 WHERE id = $1"#)
            .bind(THREAD)
            .bind("resource-beta")
            .execute(&pool)
            .await;
        assert!(
            matches!(blocked, Err(sqlx::Error::Database(_))),
            "post-install transfer must stay guarded, got {blocked:?}"
        );
        Ok(())
    })
    .await
}
