use std::error::Error;

use scarlett_runtime::pg::{
    workflow_state_pruning::drop_unused_state_entries,
    workflow_state_reads::load_workflow_run_state,
};
use serde_json::json;

#[path = "support/mod.rs"]
mod support;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn prunes_only_unreachable_state_and_preserves_live_versions_and_stale_runs()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let workflow_name = format!("state-pruning-{}", std::process::id());
    let child_workflow = format!("{workflow_name}-child");
    let run_id = "retention-fixture";
    let token = "retention-token";
    sqlx::query("DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = ANY($1)")
        .bind([workflow_name.as_str(), child_workflow.as_str()].as_slice())
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = ANY($1)")
        .bind([workflow_name.as_str(), child_workflow.as_str()].as_slice())
        .execute(&pool)
        .await?;
    for (workflow, last_seq, start_seq, run_token) in [
        (workflow_name.as_str(), 10_i32, Some(4_i32), Some(token)),
        (
            child_workflow.as_str(),
            1_i32,
            Some(0_i32),
            Some("child-token"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_runs
               (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared", "stateSeq",
                "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               VALUES ($1, $2, 'running', '{}'::jsonb, $3, $4, false, $3, 0, 0, $5,
                       '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"#,
        )
        .bind(workflow)
        .bind(run_id)
        .bind(last_seq)
        .bind(start_seq)
        .bind(run_token)
        .execute(&pool)
        .await?;
    }
    let child_payload =
        format!(r#"{{"workflowName":"{workflow_name}","runId":"{run_id}","seq":6,"draft":true}}"#);
    let rows = [
        (
            workflow_name.as_str(),
            1_i32,
            "state",
            r#"{"old":true}"#.to_owned(),
        ),
        (workflow_name.as_str(), 2, "state-patch", "[]".to_owned()),
        (
            workflow_name.as_str(),
            3,
            "state",
            r#"{"base":true}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            4,
            "state",
            r#"{"start":true}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            5,
            "state-draft",
            r#"{"on":{"seq":3},"ops":[]}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            6,
            "state-draft",
            r#"{"on":{"seq":5,"draft":true},"ops":[]}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            7,
            "state",
            r#"{"latest":true}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            8,
            "state-draft",
            r#"{"on":{"seq":7},"ops":[]}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            9,
            "state-draft",
            r#"{"on":{"seq":4},"ops":[]}"#.to_owned(),
        ),
        (
            workflow_name.as_str(),
            10,
            "state-base",
            json!({"workflowName": workflow_name, "runId": run_id, "seq": 8, "draft": true})
                .to_string(),
        ),
        (child_workflow.as_str(), 1, "state-base", child_payload),
    ];
    for (workflow, seq, kind, payload) in rows {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
               (workflow_name, run_id, seq, kind, step_id, payload)
               VALUES ($1, $2, $3, $4, NULL, $5::jsonb)"#,
        )
        .bind(workflow)
        .bind(run_id)
        .bind(seq)
        .bind(kind)
        .bind(payload)
        .execute(&pool)
        .await?;
    }

    drop_unused_state_entries(&pool, &workflow_name, run_id, 10, Some(token), &[9]).await?;
    let retained = sqlx::query_scalar::<_, Vec<i32>>(
        "SELECT array_agg(seq ORDER BY seq) FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(&workflow_name)
    .bind(run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(retained, [3, 4, 5, 6, 7, 8, 9, 10]);
    assert_eq!(
        load_workflow_run_state(&pool, &workflow_name, run_id, None, None).await?,
        Some(json!({"latest":true}))
    );
    assert_eq!(
        load_workflow_run_state(&pool, &child_workflow, run_id, None, None).await?,
        Some(json!({"base":true}))
    );

    drop_unused_state_entries(&pool, &workflow_name, run_id, 8, Some(token), &[]).await?;
    let after_stale_seq = entry_sequences(&pool, &workflow_name, run_id).await?;
    assert_eq!(after_stale_seq, retained);
    drop_unused_state_entries(&pool, &workflow_name, run_id, 10, Some("old-token"), &[]).await?;
    assert_eq!(
        entry_sequences(&pool, &workflow_name, run_id).await?,
        retained
    );
    assert_eq!(entry_sequences(&pool, &child_workflow, run_id).await?, [1]);

    sqlx::query("DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = ANY($1)")
        .bind([workflow_name.as_str(), child_workflow.as_str()].as_slice())
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = ANY($1)")
        .bind([workflow_name.as_str(), child_workflow.as_str()].as_slice())
        .execute(&pool)
        .await?;
    Ok(())
}

async fn entry_sequences(
    pool: &sqlx::PgPool,
    workflow_name: &str,
    run_id: &str,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT array_agg(seq ORDER BY seq) FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(pool)
    .await
}
