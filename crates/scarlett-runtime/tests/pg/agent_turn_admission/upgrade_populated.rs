use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, ensure_admission_schema,
    settle_admission_turn,
};
use scarlett_runtime::pg::mastra_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn populated_predecessor_schema_upgrades_with_null_fingerprint_and_strict_digest()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "legacy-upgrade";
        const RESOURCE: &str = "resource-alpha";

        // The harness installed the current schema; strip the settlement
        // migration to simulate a populated predecessor database.
        sqlx::query("ALTER TABLE mastra_agent_turn_admissions DROP COLUMN settlement_fingerprint")
            .execute(&pool)
            .await?;
        sqlx::query(
            "ALTER TABLE mastra_agent_turn_admissions DROP CONSTRAINT IF EXISTS mastra_agent_turn_admissions_settlement_fingerprint_check",
        )
        .execute(&pool)
        .await?;
        scarlett_runtime::pg::mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // A legacy terminal receipt with jsonb detail and no fingerprint.
        sqlx::query(
            r#"INSERT INTO mastra_agent_turn_admissions
                   (admission_id, thread_id, resource_id, seq, state, payload, created_at, updated_at, settled_at, outcome_detail)
               VALUES ('legacy-admission', $1, $2, 1, 'completed', $3::jsonb, 1765872000000, 1765872001000, 1765872001000, $4::jsonb)"#,
        )
        .bind(THREAD)
        .bind(RESOURCE)
        .bind(json!({"turn": 0}))
        .bind(json!({"status": "legacy"}))
        .execute(&pool)
        .await?;

        // The legacy receipt stays readable through the redacted surface.
        let legacy = read_admission(&pool, RESOURCE, THREAD, "legacy-admission")
            .await?
            .ok_or_else(|| io::Error::other("legacy admission vanished"))?;
        assert_eq!(legacy.state, AdmissionState::Completed);
        assert_eq!(legacy.outcome_detail, Some(json!({"status": "legacy"})));

        // The populated upgrade contract assumes a quiesced queue: only
        // terminal receipts may exist when the installer re-runs.
        let non_terminal: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM mastra_agent_turn_admissions \
             WHERE state NOT IN ('completed', 'known_failed')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(non_terminal, 0, "the populated upgrade expects a quiesced queue");

        // A user-set database-level option must survive the schema upgrade.
        let db_name: String =
            sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await?;
        sqlx::query(&format!(
            "ALTER DATABASE \"{db_name}\" SET statement_timeout = '5s'"
        ))
        .execute(&pool)
        .await?;

        // Re-running the installer migrates the populated table in place.
        ensure_admission_schema(&pool).await?;

        let setconfig: Vec<Vec<String>> = sqlx::query_scalar(
            "SELECT setconfig FROM pg_db_role_setting \
             WHERE setdatabase = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_all(&pool)
        .await?;
        assert!(
            setconfig.iter().flatten().any(|entry| entry.contains("statement_timeout")),
            "the upgrade must preserve user database settings, got {setconfig:?}"
        );
        sqlx::query(&format!("ALTER DATABASE \"{db_name}\" RESET statement_timeout"))
            .execute(&pool)
            .await?;
        let legacy_after: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT settlement_fingerprint FROM mastra_agent_turn_admissions WHERE admission_id='legacy-admission'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            legacy_after,
            None,
            "legacy terminal receipts keep a NULL fingerprint and never match a replayed digest"
        );

        // A fresh settlement on the same thread records its 32-byte digest.
        let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            1,
            "owner-1",
            600_000,
        )
        .await?;
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-up-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("up prompt"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-up-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("up answer"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await?;
        assert!(!settled.already_settled);
        let fresh_digest: Vec<u8> =
            sqlx::query_scalar("SELECT settlement_fingerprint FROM mastra_agent_turn_admissions WHERE admission_id=$1")
                .bind(&admitted.admission_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(fresh_digest.len(), 32);

        // The reinstated constraint rejects a non-32-byte digest.
        let bad_digest = sqlx::query(
            "UPDATE mastra_agent_turn_admissions SET settlement_fingerprint=$2 WHERE admission_id=$1",
        )
        .bind("legacy-admission")
        .bind(vec![7u8; 31])
        .execute(&pool)
        .await;
        assert!(
            bad_digest.is_err(),
            "a 31-byte digest must violate the fingerprint check"
        );
        Ok(())
    })
    .await
}
