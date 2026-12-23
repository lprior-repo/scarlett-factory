use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, ensure_admission_schema,
    settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn schema_install_runs_alongside_live_queue_traffic_without_deadlock()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const RESOURCE: &str = "resource-alpha";

        let installer_pool = pool.clone();
        let installer = tokio::spawn(async move {
            for _ in 0..5 {
                ensure_admission_schema(&installer_pool).await?;
            }
            Ok::<(), Box<dyn Error + Send + Sync>>(())
        });

        let mut queue_tasks = Vec::new();
        for index in 0..4i64 {
            let queue_pool = pool.clone();
            queue_tasks.push(tokio::spawn(async move {
                let thread = format!("concurrent-{index}");
                scarlett_runtime::pg::scarlett_memory::ensure_thread(
                    &queue_pool,
                    &thread,
                    RESOURCE,
                )
                .await?;
                for turn in 1..=3i64 {
                    let admitted =
                        admit(&queue_pool, &thread, RESOURCE, json!({"turn": turn})).await?;
                    let claimed =
                        claim_next_turn(&queue_pool, RESOURCE, &thread, "owner", 600_000).await?;
                    let ClaimOutcome::Claimed(_, _) = claimed else {
                        return Err(io::Error::other(format!(
                            "expected Claimed on {thread} turn {turn}, got {claimed:?}"
                        ))
                        .into());
                    };
                    let permission = begin_effect(
                        &queue_pool,
                        RESOURCE,
                        &thread,
                        &admitted.admission_id,
                        1,
                        "owner",
                        600_000,
                    )
                    .await?;
                    settle_admission_turn(
                        &queue_pool,
                        RESOURCE,
                        &thread,
                        &permission,
                        &Settlement::Completed {
                            detail: json!({"status": "ok"}),
                            user: NewMessage {
                                id: &format!("msg-{index}-{turn}-user"),
                                thread_id: &thread,
                                resource_id: RESOURCE,
                                role: "user",
                                content: v2_text_body(&format!("prompt {index}-{turn}")),
                                created_at: Some("2026-12-16T10:00:00.000Z"),
                            },
                            assistant: NewMessage {
                                id: &format!("msg-{index}-{turn}-assistant"),
                                thread_id: &thread,
                                resource_id: RESOURCE,
                                role: "assistant",
                                content: v2_text_body(&format!("answer {index}-{turn}")),
                                created_at: Some("2026-12-16T10:00:01.000Z"),
                            },
                        },
                    )
                    .await?;
                    assert_eq!(
                        scarlett_runtime::pg::scarlett_memory::count_messages(
                            &queue_pool,
                            &thread,
                            RESOURCE
                        )
                        .await?,
                        turn * 2,
                        "each settled turn must land exactly one pair"
                    );
                }
                Ok::<(), Box<dyn Error + Send + Sync>>(())
            }));
        }

        installer
            .await
            .map_err(|source| io::Error::other(format!("installer task panicked: {source:?}")))??;
        for task in queue_tasks {
            task.await
                .map_err(|source| io::Error::other(format!("queue task panicked: {source:?}")))??;
        }
        Ok(())
    })
    .await
}
