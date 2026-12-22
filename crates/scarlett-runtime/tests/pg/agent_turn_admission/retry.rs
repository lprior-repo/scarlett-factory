use super::*;
use scarlett_runtime::pg::agent_turn_admission::{AdmissionRequest, admit_turn, read_admission};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retry_key_replays_identical_payload_and_conflicts_on_divergence()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "retry-key";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let payload = json!({"turn": 1, "note": "hello"});

        let first = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: payload.clone(),
                retry_key: Some("rk-1"),
            },
        )
        .await?;
        let AdmissionReceipt::Admitted(row) = first else {
            return Err(io::Error::other(format!("expected Admitted, got {first:?}")).into());
        };
        assert_eq!(row.seq, 1);

        // Same retry key and same payload replays the identical admission.
        let replay = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: payload.clone(),
                retry_key: Some("rk-1"),
            },
        )
        .await?;
        let AdmissionReceipt::Replayed(receipt) = replay else {
            return Err(io::Error::other(format!("expected Replayed, got {replay:?}")).into());
        };
        assert_eq!(receipt.admission_id, row.admission_id);
        assert_eq!(receipt.seq, 1);

        // Same retry key with a different payload is refused.
        let conflict = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"turn": 2}),
                retry_key: Some("rk-1"),
            },
        )
        .await;
        assert!(
            matches!(conflict, Err(QueueAdmissionError::RetryKeyConflict { .. })),
            "a retry key with a conflicting payload must be refused, got {conflict:?}"
        );

        // A payload that differs from the admitted bytes only by whitespace
        // inside a string value is a distinct jsonb body: jsonb string equality
        // is byte-exact, so the retry key must conflict rather than replay.
        let whitespace_conflict = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"turn": 1, "note": "hello "}),
                retry_key: Some("rk-1"),
            },
        )
        .await;
        assert!(
            matches!(
                whitespace_conflict,
                Err(QueueAdmissionError::RetryKeyConflict { .. })
            ),
            "a whitespace-only payload divergence must conflict on the retry key, got {whitespace_conflict:?}"
        );

        // A different thread with the same retry key is a fresh admission.
        const OTHER_THREAD: &str = "retry-key-other";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, OTHER_THREAD, RESOURCE).await?;
        let other = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: OTHER_THREAD,
                resource_id: RESOURCE,
                payload: payload.clone(),
                retry_key: Some("rk-1"),
            },
        )
        .await?;
        let AdmissionReceipt::Admitted(other_row) = other else {
            return Err(io::Error::other(format!(
                "expected Admitted on other thread, got {other:?}"
            ))
            .into());
        };
        assert_eq!(
            other_row.seq, 1,
            "each thread has its own retry key sequence"
        );
        assert_ne!(other_row.admission_id, row.admission_id);

        // The stored retry key is visible to the operator through the read surface.
        let stored = read_admission(&pool, RESOURCE, THREAD, &row.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("admission vanished"))?;
        assert_eq!(stored.retry_key.as_deref(), Some("rk-1"));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_identical_retry_key_calls_share_one_admission()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "retry-key-concurrent";
        const RESOURCE: &str = "resource-alpha";
        const RETRY_KEY: &str = "rk-concurrent-1";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        let payload = json!({
            "turn": {
                "ordinal": 1,
                "prompt": "Summarize the March deployment log."
            },
            "context": {
                "project": "scarlett",
                "labels": ["release", "incident"]
            }
        });
        let first_request = AdmissionRequest {
            thread_id: THREAD,
            resource_id: RESOURCE,
            payload: payload.clone(),
            retry_key: Some(RETRY_KEY),
        };
        let second_request = AdmissionRequest {
            thread_id: THREAD,
            resource_id: RESOURCE,
            payload: payload.clone(),
            retry_key: Some(RETRY_KEY),
        };

        // Release both attempts together so they contend through the
        // production thread-row lock instead of testing only a sequential retry.
        let barrier = tokio::sync::Barrier::new(2);
        let (first, second) = tokio::join!(
            async {
                barrier.wait().await;
                admit_turn(&pool, &first_request).await
            },
            async {
                barrier.wait().await;
                admit_turn(&pool, &second_request).await
            },
        );
        let (first, second) = (first?, second?);
        let (admitted, replayed) = match (first, second) {
            (AdmissionReceipt::Admitted(admitted), AdmissionReceipt::Replayed(replayed))
            | (AdmissionReceipt::Replayed(replayed), AdmissionReceipt::Admitted(admitted)) => {
                (admitted, replayed)
            }
            (first, second) => {
                return Err(io::Error::other(format!(
                    "concurrent identical retries must produce one admission and one replay, got {first:?} and {second:?}"
                ))
                .into());
            }
        };

        assert_eq!(admitted.thread_id, THREAD);
        assert_eq!(admitted.resource_id, RESOURCE);
        assert_eq!(admitted.seq, 1);
        assert_eq!(admitted.state, AdmissionState::Queued);
        assert_eq!(replayed.admission_id, admitted.admission_id);
        assert_eq!(replayed.seq, admitted.seq);
        assert_eq!(replayed.state, admitted.state);

        let thread_rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_agent_turn_admissions WHERE thread_id=$1",
        )
        .bind(THREAD)
        .fetch_one(&pool)
        .await?;
        assert_eq!(thread_rows, 1, "concurrent retries must persist one row");
        let payload_matches: bool = sqlx::query_scalar(
            "SELECT payload = $3 FROM scarlett_agent_turn_admissions WHERE thread_id=$1 AND retry_key=$2",
        )
        .bind(THREAD)
        .bind(RETRY_KEY)
        .bind(&payload)
        .fetch_one(&pool)
        .await?;
        assert!(payload_matches, "the persisted admission must retain the requested payload");

        let stored = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("concurrent admission vanished"))?;
        assert_eq!(stored.retry_key.as_deref(), Some(RETRY_KEY));
        assert_eq!(stored.seq, 1);
        assert_eq!(stored.state, AdmissionState::Queued);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retry_key_payload_equality_ignores_jsonb_key_order()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "retry-key-order";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        let first = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"alpha": 1, "beta": 2}),
                retry_key: Some("rk-order"),
            },
        )
        .await?;
        let AdmissionReceipt::Admitted(row) = first else {
            return Err(io::Error::other(format!("expected Admitted, got {first:?}")).into());
        };

        // The retry lookup compares payloads in SQL where jsonb equality
        // normalizes key order; a client Map preserving insertion order must
        // still replay the same admission instead of hitting RetryKeyConflict.
        let replay = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"beta": 2, "alpha": 1}),
                retry_key: Some("rk-order"),
            },
        )
        .await?;
        let AdmissionReceipt::Replayed(receipt) = replay else {
            return Err(io::Error::other(format!(
                "key-order-only payload differences must replay under one retry key, got {replay:?}"
            ))
            .into());
        };
        assert_eq!(receipt.admission_id, row.admission_id);

        // A genuinely different payload under the same key is still refused.
        let conflict = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"beta": 2, "alpha": 999}),
                retry_key: Some("rk-order"),
            },
        )
        .await;
        assert!(
            matches!(conflict, Err(QueueAdmissionError::RetryKeyConflict { .. })),
            "a truly conflicting payload must still be refused, got {conflict:?}"
        );
        Ok(())
    })
    .await
}
