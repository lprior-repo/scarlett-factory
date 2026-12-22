use std::error::Error;

use scarlett_runtime::pg::workflow_full_run::{
    SuccessfulSteps, WorkflowFullRunError, load_workflow_run,
};
use serde_json::json;

#[path = "support/mod.rs"]
mod support;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn projects_full_run_with_references_and_summarizes_only_successful_steps()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    sqlx::raw_sql(support::fixtures::FULL_RUN)
        .execute(&pool)
        .await?;
    let full = load_workflow_run(&pool, "full-child", "full-run", SuccessfulSteps::Full)
        .await?
        .ok_or("existing workflow run missing")?;
    assert_eq!(full["state"], json!({"keep":"parent","draft":"included"}));
    assert_eq!(
        full["steps"],
        json!({
            "input":{"status":"success","output":"input stays full"},
            "replaced":{"status":"success","metadata":null,"output":"replacement output"},
            "failure":{"status":"failed","output":"failure stays full"},
            "patched":{"status":"success","startedAt":3,"output":"patch output"},
            "plain":null,
        })
    );
    assert_eq!(full["header"], json!({"status":"running"}));
    assert_eq!(full["runToken"], "full-run-fixture");
    assert_eq!(full["lastSeq"], 11);
    assert_eq!(full["summarizedStepIds"], json!([]));
    assert!(full.get("resourceId").is_none());
    let summary = load_workflow_run(&pool, "full-child", "full-run", SuccessfulSteps::Summary)
        .await?
        .ok_or("existing workflow run missing")?;
    assert_eq!(
        summary["steps"],
        json!({
            "input":{"status":"success","output":"input stays full"},
            "replaced":{"status":"success","metadata":null},
            "failure":{"status":"failed","output":"failure stays full"},
            "patched":{"status":"success","startedAt":3},
            "plain":null,
        })
    );
    assert_eq!(summary["summarizedStepIds"], json!(["replaced", "patched"]));
    assert_eq!(summary["state"], full["state"]);
    assert_eq!(
        load_workflow_run(&pool, "missing", "full-run", SuccessfulSteps::Full).await?,
        None
    );
    sqlx::query(r#"INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
        VALUES ('full-child','full-run',12,'step-patch','absent','[{"op":"set","path":[],"value":1}]')"#)
        .execute(&pool).await?;
    assert!(
        matches!(load_workflow_run(&pool, "full-child", "full-run", SuccessfulSteps::Full).await,
        Err(WorkflowFullRunError::AbsentStepPatch(id)) if id == "absent")
    );
    sqlx::raw_sql("DELETE FROM public.scarlett_workflow_run_entries WHERE run_id = 'full-run'; DELETE FROM public.scarlett_workflow_runs WHERE run_id = 'full-run';")
        .execute(&pool).await?;
    Ok(())
}
