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
    sqlx::raw_sql(r#"
        INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared", "stateSeq",
             "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        VALUES
            ('state-array', 'shared', 'running', '{}'::jsonb, 2, 0, false, 2, 0, 0, 'state-fixture', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
            ('state-array-base', 'shared', 'running', '{}'::jsonb, 1, 0, false, 1, 0, 0, 'state-fixture', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
            ('state-array-child', 'shared', 'running', '{}'::jsonb, 2, 0, false, 2, 0, 0, 'state-fixture', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
            ('state-root-array', 'shared', 'running', '{}'::jsonb, 4, 0, false, 4, 0, 0, 'state-fixture', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
        INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
        VALUES
            ('state-array', 'shared', 1, 'state', NULL, '[1,2]'::jsonb),
            ('state-array', 'shared', 2, 'state-patch', NULL, '[{"op":"set","path":[2],"value":3}]'::jsonb),
            ('state-array-base', 'shared', 1, 'state', NULL, '[1,2]'::jsonb),
            ('state-array-child', 'shared', 1, 'state-base', NULL, '{"workflowName":"state-array-base","runId":"shared","seq":1}'::jsonb),
            ('state-array-child', 'shared', 2, 'state-patch', NULL, '[{"op":"set","path":[2],"value":3}]'::jsonb),
            ('state-root-array', 'shared', 1, 'state', NULL, '{"old":true}'::jsonb),
            ('state-root-array', 'shared', 2, 'state-patch', NULL, '[{"op":"set","path":[],"value":[1,2]}]'::jsonb),
            ('state-root-array', 'shared', 3, 'state-patch', NULL, '[{"op":"set","path":[2],"value":3}]'::jsonb),
            ('state-root-array', 'shared', 4, 'state-patch', NULL, '[{"op":"set","path":["0"],"value":9}]'::jsonb)
    "#).execute(&pool).await?;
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
        (
            "state-array",
            None,
            Some(keys.as_slice()),
            Some(json!([1, 2, 3])),
        ),
        ("state-array", None, Some(&[]), Some(json!([1, 2, 3]))),
        (
            "state-array-child",
            None,
            Some(keys.as_slice()),
            Some(json!([1, 2, 3])),
        ),
        ("state-array-child", None, Some(&[]), Some(json!([1, 2, 3]))),
        (
            "state-root-array",
            None,
            Some(keys.as_slice()),
            Some(json!([9, 2, 3])),
        ),
        ("state-root-array", None, Some(&[]), Some(json!([9, 2, 3]))),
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
        .bind(&["state-parent", "state-child", "state-orphan", "state-empty", "state-false", "state-array", "state-array-base", "state-array-child", "state-root-array", "state-cycle"][..])
        .execute(&pool).await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE run_id = 'shared' AND workflow_name = ANY($1)")
        .bind(&["state-parent", "state-child", "state-orphan", "state-empty", "state-false", "state-array", "state-array-base", "state-array-child", "state-root-array", "state-cycle"][..])
        .execute(&pool).await?;
    Ok(())
}
