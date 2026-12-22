use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::{MemoryError, NewMessage, Order};
use serde_json::json;

const TS_USER: &str = "2026-12-16T10:00:00.000Z";
const TS_ASSISTANT: &str = "2026-12-16T10:00:01.000Z";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn pair_validation_rejects_malformed_nonv2_reversed_and_out_of_range_bodies()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "body-validation";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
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

        let attempt =
            |user_role: &'static str,
             assistant_role: &'static str,
             user_id: &'static str,
             assistant_id: &'static str,
             user_content: &'static str,
             assistant_content: &'static str,
             user_ts: Option<&'static str>,
             assistant_ts: Option<&'static str>| {
                let pool_ref = &pool;
                let permission_ref = &permission;
                async move {
                settle_admission_turn(
                    pool_ref,
                    RESOURCE,
                    THREAD,
                    permission_ref,
                    &Settlement::Completed {
                        detail: json!({"status": "ok"}),
                        user: NewMessage {
                            id: user_id,
                            thread_id: THREAD,
                            resource_id: RESOURCE,
                            role: user_role,
                            content: user_content,
                            created_at: user_ts,
                        },
                        assistant: NewMessage {
                            id: assistant_id,
                            thread_id: THREAD,
                            resource_id: RESOURCE,
                            role: assistant_role,
                            content: assistant_content,
                            created_at: assistant_ts,
                        },
                    },
                )
                .await
                }
            };

        // Reversed named slots are rejected, not silently repaired.
        let reversed = attempt(
            "assistant", "user", "msg-bv-rev-u", "msg-bv-rev-a",
            v2_text_body("rev prompt"), v2_text_body("rev answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(reversed, Err(QueueAdmissionError::InvalidPair)),
            "reversed role slots must be InvalidPair, got {reversed:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Empty and duplicate message ids collide at the pair fence.
        let empty_id = attempt(
            "user", "assistant", "", "msg-bv-empty-a",
            v2_text_body("empty prompt"), v2_text_body("empty answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(empty_id, Err(QueueAdmissionError::PairIdConflict)),
            "an empty message id must be PairIdConflict, got {empty_id:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        let duplicate_id = attempt(
            "user", "assistant", "msg-bv-dup", "msg-bv-dup",
            v2_text_body("dup prompt"), v2_text_body("dup answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(duplicate_id, Err(QueueAdmissionError::PairIdConflict)),
            "duplicate message ids must be PairIdConflict, got {duplicate_id:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Missing timestamps are typed before any lock.
        let missing_ts = attempt(
            "user", "assistant", "msg-bv-mts-u", "msg-bv-mts-a",
            v2_text_body("mts prompt"), v2_text_body("mts answer"),
            None, Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(missing_ts, Err(QueueAdmissionError::InvalidPairTimestamp)),
            "a missing timestamp must be InvalidPairTimestamp, got {missing_ts:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Offset and non-millisecond formats fail the strict parser.
        let offset_ts = attempt(
            "user", "assistant", "msg-bv-ots-u", "msg-bv-ots-a",
            v2_text_body("ots prompt"), v2_text_body("ots answer"),
            Some("2026-12-16T10:00:00.000+00:00"), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(offset_ts, Err(QueueAdmissionError::InvalidPairTimestamp)),
            "an offset timestamp must be InvalidPairTimestamp, got {offset_ts:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        let no_millis_ts = attempt(
            "user", "assistant", "msg-bv-nms-u", "msg-bv-nms-a",
            v2_text_body("nms prompt"), v2_text_body("nms answer"),
            Some("2026-12-16T10:00:00Z"), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(no_millis_ts, Err(QueueAdmissionError::InvalidPairTimestamp)),
            "a non-millisecond timestamp must be InvalidPairTimestamp, got {no_millis_ts:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Year zero is rejected at the boundary; PostgreSQL would reject the cast.
        let year_zero = attempt(
            "user", "assistant", "msg-bv-yz-u", "msg-bv-yz-a",
            v2_text_body("yz prompt"), v2_text_body("yz answer"),
            Some("0000-12-16T10:00:00.000Z"), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(year_zero, Err(QueueAdmissionError::InvalidPairTimestamp)),
            "year zero must be InvalidPairTimestamp, got {year_zero:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // A non-leap February 29 fails calendar validation.
        let bad_leap = attempt(
            "user", "assistant", "msg-bv-bl-u", "msg-bv-bl-a",
            v2_text_body("bl prompt"), v2_text_body("bl answer"),
            Some("2023-02-29T00:00:00.000Z"), Some("2023-02-29T00:00:01.000Z"),
        )
        .await;
        assert!(
            matches!(bad_leap, Err(QueueAdmissionError::InvalidPairTimestamp)),
            "a non-leap February 29 must be InvalidPairTimestamp, got {bad_leap:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Equal instants violate the strict user-before-assistant order.
        let tie = attempt(
            "user", "assistant", "msg-bv-tie-u", "msg-bv-tie-a",
            v2_text_body("tie prompt"), v2_text_body("tie answer"),
            Some(TS_ASSISTANT), Some(TS_ASSISTANT),
        )
        .await;
        assert!(
            matches!(tie, Err(QueueAdmissionError::PairOrderInvalid)),
            "tied timestamps must be PairOrderInvalid, got {tie:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Malformed JSON in either role fails before locks, as a typed format error.
        let malformed_user = attempt(
            "user", "assistant", "msg-bv-mu-u", "msg-bv-mu-a",
            "{not valid json", v2_text_body("mu answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = malformed_user else {
            return Err(io::Error::other(format!(
                "malformed user JSON must fail the settle, got {malformed_user:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "malformed user JSON must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        let malformed_assistant = attempt(
            "user", "assistant", "msg-bv-ma-u", "msg-bv-ma-a",
            v2_text_body("ma prompt"), "{not valid json",
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = malformed_assistant else {
            return Err(io::Error::other(format!(
                "malformed assistant JSON must fail the settle, got {malformed_assistant:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "malformed assistant JSON must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Valid JSON that is not the queued v2 representation is rejected.
        let non_v2 = attempt(
            "user", "assistant", "msg-bv-nv-u", "msg-bv-nv-a",
            r#"{"format":1,"content":"nv prompt","parts":[{"type":"text","text":"nv prompt"}]}"#,
            v2_text_body("nv answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = non_v2 else {
            return Err(io::Error::other(format!(
                "non-v2 JSON must fail the settle, got {non_v2:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "non-v2 JSON must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // A valid JSON scalar is not an object and fails the same fence.
        let scalar = attempt(
            "user", "assistant", "msg-bv-sc-u", "msg-bv-sc-a",
            "42", v2_text_body("sc answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = scalar else {
            return Err(io::Error::other(format!(
                "a JSON scalar body must fail the settle, got {scalar:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "a JSON scalar body must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // The exact bytes are bounded before hashing.
        let oversized = attempt(
            "user", "assistant", "msg-bv-os-u", "msg-bv-os-a",
            v2_text_body(&"x".repeat(70_000)), v2_text_body("os answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = oversized else {
            return Err(io::Error::other(format!(
                "an oversized transcript body must fail the settle, got {oversized:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "an oversized transcript body must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // A mirror that disagrees byte-for-byte with parts[0].text fails the
        // exact-mirror fence: no metadata shape is accepted as ambiguity.
        let mirror_mismatch = attempt(
            "user", "assistant", "msg-bv-mm-u", "msg-bv-mm-a",
            r#"{"format":2,"content":"mm prompt","parts":[{"type":"text","text":"mm prompt DIFFERENT","createdAt":1765872000000}]}"#,
            v2_text_body("mm answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = mirror_mismatch else {
            return Err(io::Error::other(format!(
                "a mirror mismatch must fail the settle, got {mirror_mismatch:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "a mirror mismatch must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // A part whose type is not exactly "text" fails the same fence.
        let non_text_part = attempt(
            "user", "assistant", "msg-bv-nt-u", "msg-bv-nt-a",
            r#"{"format":2,"content":"nt prompt","parts":[{"type":"tool-invocation","text":"nt prompt","createdAt":1765872000000}]}"#,
            v2_text_body("nt answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = non_text_part else {
            return Err(io::Error::other(format!(
                "a non-text part must fail the settle, got {non_text_part:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "a non-text part must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // Exactly one text part is the contract: a second text part makes the
        // mirror/fingerprint binding ambiguous and is rejected, not guessed at.
        let multi_part = attempt(
            "user", "assistant", "msg-bv-mp-u", "msg-bv-mp-a",
            r#"{"format":2,"content":"mp prompt","parts":[{"type":"text","text":"mp prompt","createdAt":1765872000000},{"type":"text","text":"mp prompt","createdAt":1765872000001}]}"#,
            v2_text_body("mp answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = multi_part else {
            return Err(io::Error::other(format!(
                "a multi-part body must fail the settle, got {multi_part:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "a multi-part body must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // providerMetadata is supported only as a JSON object: an array where
        // the object belongs is a metadata shape hazard.
        let meta_array = attempt(
            "user", "assistant", "msg-bv-ma2-u", "msg-bv-ma2-a",
            r#"{"format":2,"content":"meta prompt","parts":[{"type":"text","text":"meta prompt","createdAt":1765872000000,"providerMetadata":["openai"]}]}"#,
            v2_text_body("meta answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = meta_array else {
            return Err(io::Error::other(format!(
                "array providerMetadata must fail the settle, got {meta_array:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "array providerMetadata must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // A scalar providerMetadata is rejected the same way.
        let meta_scalar = attempt(
            "user", "assistant", "msg-bv-ms-u", "msg-bv-ms-a",
            r#"{"format":2,"content":"meta prompt","parts":[{"type":"text","text":"meta prompt","createdAt":1765872000000,"providerMetadata":42}]}"#,
            v2_text_body("meta answer"),
            Some(TS_USER), Some(TS_ASSISTANT),
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = meta_scalar else {
            return Err(io::Error::other(format!(
                "scalar providerMetadata must fail the settle, got {meta_scalar:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "scalar providerMetadata must be a transcript format error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // A valid leap-date pair settles and lands the exact bytes, roles, and
        // both timestamp columns, readable in strict order through the reader.
        let settled = attempt(
            "user", "assistant", "msg-bv-ok-u", "msg-bv-ok-a",
            v2_text_body("leap prompt"), v2_text_body("leap answer"),
            Some("2024-02-29T00:00:00.000Z"), Some("2024-02-29T00:00:01.000Z"),
        )
        .await?;
        assert!(!settled.already_settled);
        assert_eq!(settled.state, AdmissionState::Completed);

        // The stored column carries the production bytes verbatim: no
        // re-serialization, no normalization, no metadata shape drift.
        let stored_user_raw: String =
            sqlx::query_scalar("SELECT content FROM scarlett_messages WHERE id='msg-bv-ok-u'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_user_raw, v2_text_body("leap prompt"));
        let stored_assistant_raw: String =
            sqlx::query_scalar("SELECT content FROM scarlett_messages WHERE id='msg-bv-ok-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_assistant_raw, v2_text_body("leap answer"));

        let stored_user: serde_json::Value =
            sqlx::query_scalar("SELECT content::json FROM scarlett_messages WHERE id='msg-bv-ok-u'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_user["format"], json!(2));
        assert_eq!(stored_user["content"], json!("leap prompt"));
        assert_eq!(stored_user["parts"][0]["text"], json!("leap prompt"));
        let stored_assistant: serde_json::Value =
            sqlx::query_scalar("SELECT content::json FROM scarlett_messages WHERE id='msg-bv-ok-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_assistant["format"], json!(2));
        assert_eq!(stored_assistant["content"], json!("leap answer"));
        assert_eq!(stored_assistant["parts"][0]["text"], json!("leap answer"));

        let created_at: String =
            sqlx::query_scalar("SELECT \"createdAt\"::text FROM scarlett_messages WHERE id='msg-bv-ok-u'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(created_at, "2024-02-29 00:00:00");
        let created_at_z: String =
            sqlx::query_scalar("SELECT \"createdAtZ\"::text FROM scarlett_messages WHERE id='msg-bv-ok-u'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(created_at_z, "2024-02-29 00:00:00+00");

        let messages = scarlett_runtime::pg::scarlett_memory::list_messages(&pool, THREAD, RESOURCE, 0, 10, Order::Asc).await?;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["id"], json!("msg-bv-ok-u"));
        assert_eq!(messages[0]["role"], json!("user"));
        assert_eq!(messages[1]["id"], json!("msg-bv-ok-a"));
        assert_eq!(messages[1]["role"], json!("assistant"));

        // providerMetadata survives as an object part key: the stored bytes
        // carry it verbatim, mirror equality holds, and the receipt binds.
        // This is a distinct queued turn with its own admission and effect
        // permission, so it settles fresh rather than replaying the first
        // terminal receipt (whose fingerprint binds a different pair).
        const META_BODY: &str = r#"{"format":2,"content":"meta keep prompt","parts":[{"type":"text","text":"meta keep prompt","createdAt":1765872000000,"providerMetadata":{"openai":{"cacheControl":true}}}]}"#;
        let meta_admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 2})).await?;
        let meta_claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-bv-meta", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = meta_claimed else {
            return Err(io::Error::other(format!(
                "expected Claimed for the metadata turn, got {meta_claimed:?}"
            ))
            .into());
        };
        let meta_permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &meta_admitted.admission_id,
            1,
            "owner-bv-meta",
            600_000,
        )
        .await?;
        let meta_settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &meta_permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-bv-mk-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: META_BODY,
                    created_at: Some(TS_USER),
                },
                assistant: NewMessage {
                    id: "msg-bv-mk-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("meta keep answer"),
                    created_at: Some(TS_ASSISTANT),
                },
            },
        )
        .await?;
        assert!(!meta_settled.already_settled);
        assert_eq!(meta_settled.state, AdmissionState::Completed);
        let stored_meta: String =
            sqlx::query_scalar("SELECT content FROM scarlett_messages WHERE id='msg-bv-mk-u'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_meta, META_BODY);
        let stored_meta_json: serde_json::Value =
            sqlx::query_scalar("SELECT content::json FROM scarlett_messages WHERE id='msg-bv-mk-u'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_meta_json["parts"][0]["providerMetadata"]["openai"]["cacheControl"], json!(true));
        assert_eq!(stored_meta_json["content"], json!("meta keep prompt"));
        assert_eq!(stored_meta_json["parts"][0]["text"], json!("meta keep prompt"));
        Ok(())
    })
    .await
}
