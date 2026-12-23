use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, list_thread_admissions,
    settle_admission_turn, thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn transfer_and_delete_are_guarded_until_admissions_are_terminal()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "transfer-guard";
        const RESOURCE: &str = "resource-alpha";
        const MOVED: &str = "resource-beta";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let first = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        // Transfer blocked while the admission is queued.
        let blocked_transfer =
            sqlx::query(r#"UPDATE scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
                .bind(THREAD)
                .bind(MOVED)
                .execute(&pool)
                .await;
        let Err(sqlx::Error::Database(db)) = blocked_transfer else {
            return Err(
                io::Error::other("thread transfer must be blocked by the admission guard").into(),
            );
        };
        let message = db.message();
        assert!(
            message.contains("nonterminal agent-turn admission"),
            "guard message must name the blocking reason, got: {message}"
        );
        assert!(
            message.contains(&first.admission_id),
            "guard message must name the blocking admission, got: {message}"
        );

        // Delete blocked while the admission is queued.
        let blocked_delete = sqlx::query(r#"DELETE FROM scarlett_threads WHERE id = $1"#)
            .bind(THREAD)
            .execute(&pool)
            .await;
        let Err(sqlx::Error::Database(db)) = blocked_delete else {
            return Err(
                io::Error::other("thread delete must be blocked by the admission guard").into(),
            );
        };
        assert!(
            db.message().contains(&first.admission_id),
            "delete guard must name the blocking admission, got: {}",
            db.message()
        );

        // Drive the admission terminal.
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &first.admission_id,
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
                    id: "msg-tg-user",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("prompt"),
                    created_at: Some("2026-12-16T14:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-tg",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("ok"),
                    created_at: Some("2026-12-16T14:00:01.000Z"),
                },
            },
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);
        assert!(!settled.already_settled);

        // The transfer now writes the new resource.
        let moved = sqlx::query(r#"UPDATE scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
            .bind(THREAD)
            .bind(MOVED)
            .execute(&pool)
            .await?
            .rows_affected();
        assert_eq!(moved, 1, "a terminal queue must let the transfer through");
        assert!(scarlett_runtime::pg::scarlett_memory::thread_exists(&pool, THREAD, MOVED).await?);
        assert!(
            !scarlett_runtime::pg::scarlett_memory::thread_exists(&pool, THREAD, RESOURCE).await?
        );

        // The previous owner loses every read surface.
        expect_resource_mismatch(
            read_admission(&pool, RESOURCE, THREAD, &first.admission_id).await,
            RESOURCE,
            MOVED,
        )?;
        expect_resource_mismatch(
            list_thread_admissions(&pool, RESOURCE, THREAD, 0, 256).await,
            RESOURCE,
            MOVED,
        )?;
        expect_resource_mismatch(
            claim_next_turn(&pool, RESOURCE, THREAD, "owner-2", 600_000).await,
            RESOURCE,
            MOVED,
        )?;

        // The new owner inherits an empty queue, not the old queue data.
        assert_eq!(thread_admission_depth(&pool, MOVED, THREAD).await?, 0);
        let empty_claim = claim_next_turn(&pool, MOVED, THREAD, "owner-2", 600_000).await?;
        assert!(
            matches!(empty_claim, ClaimOutcome::NothingToClaim),
            "a moved thread with a terminal queue must have nothing to claim, got {empty_claim:?}"
        );

        // The new owner can run a fresh turn on the moved thread.
        let fresh = admit(&pool, THREAD, MOVED, json!({"turn": 2})).await?;
        assert_eq!(fresh.seq, 1);
        assert_eq!(fresh.resource_id, MOVED);
        assert_ne!(fresh.admission_id, first.admission_id);
        let visible = list_thread_admissions(&pool, MOVED, THREAD, 0, 256).await?;
        assert_eq!(
            visible
                .iter()
                .map(|row| row.admission_id.as_str())
                .collect::<Vec<_>>(),
            [fresh.admission_id.as_str()]
        );
        let claimed = claim_next_turn(&pool, MOVED, THREAD, "owner-2", 600_000).await?;
        let ClaimOutcome::Claimed(row, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        assert_eq!(row.admission_id, fresh.admission_id);
        let permission = begin_effect(
            &pool,
            MOVED,
            THREAD,
            &fresh.admission_id,
            1,
            "owner-2",
            600_000,
        )
        .await?;
        let settled = settle_admission_turn(
            &pool,
            MOVED,
            THREAD,
            &permission,
            &Settlement::KnownFailed {
                detail: json!({"status": "failed"}),
            },
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::KnownFailed);

        // Delete allowed once everything is terminal.
        let deleted = sqlx::query(r#"DELETE FROM scarlett_threads WHERE id = $1"#)
            .bind(THREAD)
            .execute(&pool)
            .await?
            .rows_affected();
        assert_eq!(deleted, 1);
        assert!(!scarlett_runtime::pg::scarlett_memory::thread_exists(&pool, THREAD, MOVED).await?);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn guard_raises_one_sqlstate_for_blocked_transfer_and_delete()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "guard-sqlstate";
        const RESOURCE: &str = "resource-alpha";
        const MOVED: &str = "resource-beta";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        // An update that leaves resourceId untouched bypasses the guard.
        let unchanged =
            sqlx::query(r#"UPDATE scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
                .bind(THREAD)
                .bind(RESOURCE)
                .execute(&pool)
                .await?;
        assert_eq!(
            unchanged.rows_affected(),
            1,
            "a no-op resource update must pass the guard"
        );

        let blocked_transfer =
            sqlx::query(r#"UPDATE scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
                .bind(THREAD)
                .bind(MOVED)
                .execute(&pool)
                .await;
        let Err(sqlx::Error::Database(db)) = blocked_transfer else {
            return Err(io::Error::other("guard must block a real transfer").into());
        };
        assert_eq!(
            db.code().as_deref(),
            Some("P0001"),
            "a blocked transfer must raise the unified guard SQLSTATE"
        );

        let blocked_delete = sqlx::query(r#"DELETE FROM scarlett_threads WHERE id = $1"#)
            .bind(THREAD)
            .execute(&pool)
            .await;
        let Err(sqlx::Error::Database(db)) = blocked_delete else {
            return Err(
                io::Error::other("guard must block a delete under an active admission").into(),
            );
        };
        assert_eq!(
            db.code().as_deref(),
            Some("P0001"),
            "a blocked delete must share the transfer guard SQLSTATE"
        );
        assert!(
            db.message().contains(&admitted.admission_id),
            "guard message must name the blocking admission, got: {}",
            db.message()
        );
        Ok(())
    })
    .await
}
