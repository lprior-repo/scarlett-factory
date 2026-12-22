use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, begin_effect, claim_next_turn, list_thread_admissions,
};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn redacted_projection_never_carries_effect_token_or_payload()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "projection";
        const RESOURCE: &str = "resource-alpha";
        const MARKER: &str = "payload-secret-77";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let payload = json!({"marker": MARKER, "turn": 1});
        let receipt = admit_turn(&pool, &AdmissionRequest {
            thread_id: THREAD,
            resource_id: RESOURCE,
            payload: payload.clone(),
            retry_key: Some("rk-proj"),
        })
        .await?;
        let AdmissionReceipt::Admitted(redacted) = receipt else {
            return Err(io::Error::other(format!("expected Admitted, got {receipt:?}")).into());
        };
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(&pool, RESOURCE, THREAD, &redacted.admission_id, 1, "owner-1", 600_000).await?;

        // The server-side row really carries the token and payload, so the
        // projection assertions below strip them rather than trivially pass.
        let stored: Option<(Option<String>, Value)> = sqlx::query_as(
            "SELECT effect_token, payload FROM scarlett_agent_turn_admissions WHERE admission_id = $1",
        )
        .bind(&redacted.admission_id)
        .fetch_optional(&pool)
        .await?;
        let stored = stored.ok_or_else(|| io::Error::other("admission row vanished"))?;
        let token = stored.0.ok_or_else(|| io::Error::other("effect token missing server-side"))?;
        assert!(!token.is_empty());
        assert_eq!(stored.1["marker"], json!(MARKER));

        let listed = read_admission(&pool, RESOURCE, THREAD, &redacted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("redacted admission vanished"))?;
        let page = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 1).await?;
        let [page_item] = page.as_slice() else {
            return Err(io::Error::other("expected one admission in the list").into());
        };
        for candidate in [serde_json::to_value(&redacted)?, serde_json::to_value(&listed)?, serde_json::to_value(page_item)?] {
            let object = candidate
                .as_object()
                .ok_or_else(|| io::Error::other("redacted admission is not an object"))?;
            assert!(object.get("payload").is_none(), "projection must not carry payload");
            for key in object.keys() {
                assert!(
                    !key.to_lowercase().contains("token"),
                    "projection must not carry token field {key}"
                );
            }
            let serialized = serde_json::to_string(&candidate)?;
            assert!(
                !serialized.contains(MARKER),
                "projection must not leak the payload marker"
            );
            assert!(
                !serialized.contains(&token),
                "projection must not leak the effect token"
            );
        }

        // The permission surface exposes the payload through its accessor and
        // the fencing values, never the token.
        assert_eq!(permission.payload()["marker"], json!(MARKER));
        assert_eq!(permission.admission_id(), redacted.admission_id);
        assert_eq!(permission.generation(), 1);
        assert!(permission.effect_deadline_ms() > permission.effect_started_at_ms());
        Ok(())
    })
    .await
}
