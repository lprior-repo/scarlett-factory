use std::error::Error;

use scarlett_runtime::pg::workflow_state_reads::{WorkflowStateReadError, load_workflow_run_state};
use serde_json::json;

#[path = "support/mod.rs"]
mod support;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn reads_historical_state_across_drafts_and_projects_keys_after_patches()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    sqlx::raw_sql(support::fixtures::STATE_JOURNAL)
        .execute(&pool)
        .await?;
    let keys = [
        "picked".to_owned(),
        "fromDraft".to_owned(),
        "missing".to_owned(),
    ];
    let cases = [
        ("state-parent", Some(0), None, Some(json!({}))),
        ("state-parent", Some(1), None, Some(json!({"old": true}))),
        (
            "state-parent",
            None,
            None,
            Some(json!({"picked": {"count": 2}, "keep": "parent", "hidden": "large"})),
        ),
        (
            "state-child",
            Some(1),
            None,
            Some(
                json!({"picked": {"count": 2, "draft": true}, "keep": "parent", "hidden": "large", "fromDraft": "first"}),
            ),
        ),
        (
            "state-child",
            Some(2),
            Some(keys.as_slice()),
            Some(json!({"picked": {"count": 9, "draft": true}, "fromDraft": "first"})),
        ),
        (
            "state-child",
            Some(3),
            Some(keys.as_slice()),
            Some(json!({"picked": null})),
        ),
        (
            "state-child",
            None,
            None,
            Some(json!({"picked": null, "root": 7})),
        ),
        ("state-child", None, Some(&[]), Some(json!({}))),
        ("state-orphan", None, None, Some(json!({"survives": true}))),
        ("state-empty", None, None, Some(json!({}))),
        (
            "state-false",
            None,
            Some(keys.as_slice()),
            Some(json!(false)),
        ),
        ("missing", None, None, None),
    ];
    for (workflow_name, seq, keys, expected) in cases {
        assert_eq!(
            load_workflow_run_state(&pool, workflow_name, "shared", seq, keys).await?,
            expected,
            "{workflow_name} at {seq:?}, keys={keys:?}"
        );
    }
    assert!(matches!(
        load_workflow_run_state(&pool, "state-cycle", "shared", None, None).await,
        Err(WorkflowStateReadError::ReferenceCycle { seq: Some(1), .. })
    ));
    assert!(matches!(
        load_workflow_run_state(&pool, "state-parent", "shared", Some(u64::MAX), None).await,
        Err(WorkflowStateReadError::SequenceOutOfRange(u64::MAX))
    ));
    sqlx::query("DELETE FROM public.scarlett_workflow_run_entries WHERE run_id = 'shared' AND workflow_name = ANY($1)")
        .bind(&["state-parent", "state-child", "state-orphan", "state-empty", "state-false", "state-cycle"][..])
        .execute(&pool).await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE run_id = 'shared' AND workflow_name = ANY($1)")
        .bind(&["state-parent", "state-child", "state-orphan", "state-empty", "state-false", "state-cycle"][..])
        .execute(&pool).await?;
    Ok(())
}
