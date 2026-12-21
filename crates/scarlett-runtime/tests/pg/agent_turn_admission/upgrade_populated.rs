use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, QueueAdmissionError, Settlement, begin_effect, claim_next_turn,
    ensure_admission_schema, settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::{NewMessage, Order};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn populated_predecessor_schema_upgrades_with_null_fingerprint_and_strict_digest()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "legacy-upgrade";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // Prepare a real in-flight turn and retain its effect permission. The
        // predecessor version can settle the turn, but has no fingerprint
        // column to bind that terminal receipt to its transcript.
        let legacy_admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 0})).await?;
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-legacy", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let legacy_permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &legacy_admitted.admission_id,
            1,
            "owner-legacy",
            600_000,
        )
        .await?;
        let legacy_detail = json!({"status": "legacy"});
        let legacy_user = NewMessage {
            id: "msg-up-legacy-user",
            thread_id: THREAD,
            resource_id: RESOURCE,
            role: "user",
            content: v2_text_body("legacy prompt"),
            created_at: Some("2026-12-16T10:00:00.000Z"),
        };
        let legacy_assistant = NewMessage {
            id: "msg-up-legacy-assistant",
            thread_id: THREAD,
            resource_id: RESOURCE,
            role: "assistant",
            content: v2_text_body("legacy answer"),
            created_at: Some("2026-12-16T10:00:01.000Z"),
        };

        // Strip the settlement migration and atomically simulate a populated
        // predecessor's terminal receipt plus its already-written transcript.
        sqlx::query("ALTER TABLE scarlett_agent_turn_admissions DROP COLUMN settlement_fingerprint")
            .execute(&pool)
            .await?;
        sqlx::query(
            "ALTER TABLE scarlett_agent_turn_admissions DROP CONSTRAINT IF EXISTS scarlett_agent_turn_admissions_settlement_fingerprint_check",
        )
        .execute(&pool)
        .await?;
        let mut predecessor_tx = pool.begin().await?;
        let transitioned = sqlx::query(
            r#"WITH tick AS MATERIALIZED (
                   SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint AS ms
               )
               UPDATE scarlett_agent_turn_admissions
                  SET state='completed', outcome_detail=$2::jsonb,
                      settled_at=tick.ms, updated_at=tick.ms
                 FROM tick
                WHERE admission_id=$1 AND state='effect_started'"#,
        )
        .bind(&legacy_admitted.admission_id)
        .bind(&legacy_detail)
        .execute(&mut *predecessor_tx)
        .await?;
        assert_eq!(
            transitioned.rows_affected(),
            1,
            "the predecessor must settle its active turn"
        );
        scarlett_runtime::pg::scarlett_memory::append_turn_in(
            &mut predecessor_tx,
            &[legacy_user, legacy_assistant],
            None,
        )
        .await?;
        predecessor_tx.commit().await?;

        // The legacy receipt stays readable through the redacted surface.
        let legacy = read_admission(&pool, RESOURCE, THREAD, &legacy_admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("legacy admission vanished"))?;
        assert_eq!(legacy.state, AdmissionState::Completed);
        assert_eq!(legacy.outcome_detail, Some(legacy_detail.clone()));

        // The populated upgrade contract assumes a quiesced queue: only
        // terminal receipts may exist when the installer re-runs.
        let non_terminal: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_agent_turn_admissions \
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
            sqlx::query_scalar("SELECT settlement_fingerprint FROM scarlett_agent_turn_admissions WHERE admission_id=$1")
                .bind(&legacy_admitted.admission_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            legacy_after,
            None,
            "legacy terminal receipts keep a NULL fingerprint and never match a replayed digest"
        );

        // A retry with the original live permission and exact settlement must
        // still conflict: a legacy terminal row has no transcript fingerprint
        // proving that this pair is the one it previously committed.
        let legacy_replay = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &legacy_permission,
            &Settlement::Completed {
                detail: legacy_detail.clone(),
                user: legacy_user,
                assistant: legacy_assistant,
            },
        )
        .await;
        assert!(
            matches!(
                legacy_replay,
                Err(QueueAdmissionError::ConflictingSettlement)
            ),
            "an identical-looking retry cannot be proven against a predecessor receipt, got {legacy_replay:?}"
        );
        let messages = scarlett_runtime::pg::scarlett_memory::list_messages(
            &pool,
            THREAD,
            RESOURCE,
            0,
            10,
            Order::Asc,
        )
        .await?;
        assert_eq!(messages.len(), 2, "the rejected retry must append no rows");
        assert_eq!(messages[0]["id"], json!("msg-up-legacy-user"));
        assert_eq!(messages[0]["role"], json!("user"));
        assert_eq!(messages[0]["content"]["content"], json!("legacy prompt"));
        assert_eq!(messages[1]["id"], json!("msg-up-legacy-assistant"));
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(messages[1]["content"]["content"], json!("legacy answer"));
        let legacy_after_replay = read_admission(
            &pool,
            RESOURCE,
            THREAD,
            &legacy_admitted.admission_id,
        )
        .await?
            .ok_or_else(|| io::Error::other("legacy admission vanished after replay"))?;
        assert_eq!(legacy_after_replay.state, AdmissionState::Completed);
        assert_eq!(legacy_after_replay.outcome_detail, Some(legacy_detail));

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
            sqlx::query_scalar("SELECT settlement_fingerprint FROM scarlett_agent_turn_admissions WHERE admission_id=$1")
                .bind(&admitted.admission_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(fresh_digest.len(), 32);

        // The reinstated constraint rejects a non-32-byte digest.
        let bad_digest = sqlx::query(
            "UPDATE scarlett_agent_turn_admissions SET settlement_fingerprint=$2 WHERE admission_id=$1",
        )
        .bind(&legacy_admitted.admission_id)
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
