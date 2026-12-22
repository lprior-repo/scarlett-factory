use super::*;
use scarlett_runtime::pg::agent_turn_admission::{AdmissionRequest, admit_turn};
use serde_json::json;

const SCHEMA_LOCK: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('scarlett_agent_turn_admissions_schema', 0))";
const DROP_FINGERPRINT_CHECK: &str = "ALTER TABLE scarlett_agent_turn_admissions DROP CONSTRAINT scarlett_agent_turn_admissions_settlement_fingerprint_check";
const ADD_FINGERPRINT_CHECK: &str = "ALTER TABLE scarlett_agent_turn_admissions ADD CONSTRAINT scarlett_agent_turn_admissions_settlement_fingerprint_check CHECK (settlement_fingerprint IS NULL OR octet_length(settlement_fingerprint) = 32)";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn waiting_installer_observes_committed_constraint_under_repeatable_read_default()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        sqlx::query(DROP_FINGERPRINT_CHECK).execute(&pool).await?;
        let mut first = pool.begin().await?;
        sqlx::query(SCHEMA_LOCK).execute(&mut *first).await?;
        let second = PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query("SET default_transaction_isolation = 'repeatable read'")
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&second)
            .await?;
        let installer = ensure_admission_schema(&second);
        tokio::pin!(installer);
        let predecessor = async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let waiting: bool =
                        sqlx::query_scalar("SELECT cardinality(pg_blocking_pids($1)) > 0")
                            .bind(pid)
                            .fetch_one(&pool)
                            .await?;
                    if waiting {
                        break Ok::<_, sqlx::Error>(());
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await??;
            sqlx::query(ADD_FINGERPRINT_CHECK)
                .execute(&mut *first)
                .await?;
            first.commit().await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        };
        let (installed, committed) = tokio::join!(&mut installer, predecessor);
        committed?;
        installed?;
        let isolation: String = sqlx::query_scalar("SHOW default_transaction_isolation")
            .fetch_one(&second)
            .await?;
        assert_eq!(isolation, "repeatable read");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_schema_install_serializes_and_reinstall_is_idempotent()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "schema-install";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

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
        let blocked = sqlx::query(r#"UPDATE scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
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
