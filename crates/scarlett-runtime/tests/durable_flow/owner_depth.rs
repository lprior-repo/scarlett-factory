use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{projects, types::StepKey};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and SCARLETT_FLOW_SANDBOX_TEST=yes"]
async fn nested_command_output_keeps_both_ancestors_alive() -> Result<(), Box<dyn std::error::Error>> {
    use scarlett_runtime::flow::steps::{Worker, workspace::Workspaces};
    if std::env::var("SCARLETT_FLOW_SANDBOX_TEST").as_deref() != Ok("yes") {
        return Err("SCARLETT_FLOW_SANDBOX_TEST=yes is required".into());
    }
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let leaf = "stall_timeout: 2s\nnodes:\n  task:\n    run: |\n      for i in 1 2 3 4 5 6; do echo alive; sleep 0.5; done\n    stall_timeout: 2s\n";
    let mut source = leaf.to_owned();
    for _ in 0..2 {
        source = format!("stall_timeout: 2s\nnodes:\n  child:\n    step: workflow\n    stall_timeout: 2s\n    config:\n      workflow: |\n{}", source.lines().map(|line| format!("        {line}\n")).collect::<String>());
    }
    let project = format!("nested-activity-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "root", &source, json!({})).await?;
    let (mut driver, _) = driver(pool, run, "nested-activity-owner").await?;
    let tmp = tempfile::tempdir()?;
    let spaces = Workspaces::new(pool.clone(), "nested-machine".into(), "nested-spaces".into(), tmp.path().to_owned(), None).await?;
    spaces.heartbeat().await?;
    for _ in 0..24 {
        driver.tick().await?;
        spaces.tick().await?;
    }
    let worker = Worker { pool: pool.clone(), machine: "nested-machine".into(), owner: "nested-worker".into(), model: None, judge: None, publish: None, remote: None };
    assert!(worker.tick("sandbox").await?);
    for _ in 0..24 { driver.tick().await?; }
    assert_eq!(projects::status(pool, &project, run).await?.as_deref(), Some("success"));
    let states: Vec<String> = sqlx::query_scalar("SELECT status FROM flow.run WHERE project_id=$1 ORDER BY run_id")
        .bind(&project).fetch_all(pool).await?;
    assert_eq!(states, vec!["success", "success", "success"]);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and SCARLETT_FLOW_SANDBOX_TEST=yes"]
async fn shell_execution_records_root_workspace() -> Result<(), Box<dyn std::error::Error>> {
    use scarlett_runtime::flow::steps::{Worker, workspace::Workspaces};
    if std::env::var("SCARLETT_FLOW_SANDBOX_TEST").as_deref() != Ok("yes") {
        return Err("SCARLETT_FLOW_SANDBOX_TEST=yes is required".into());
    }
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("root-workspace-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "root", "nodes:\n  task:\n    run: echo ready\n", json!({})).await?;
    let (mut driver, _) = driver(pool, run, "root-workspace-owner").await?;
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(pool.clone(), "root-machine".into(), "root-spaces".into(), root.path().to_owned(), None).await?;
    spaces.heartbeat().await?;
    for _ in 0..8 { driver.tick().await?; spaces.tick().await?; }
    let workspace: String = sqlx::query_scalar("SELECT sandbox_ref FROM flow.scope WHERE run_id=$1 AND execution=0 AND scope=0 AND instance=1")
        .bind(run).fetch_one(pool).await?;
    assert!(std::path::Path::new(&workspace).starts_with(root.path()));
    let worker = Worker { pool: pool.clone(), machine: "root-machine".into(), owner: "root-worker".into(), model: None, judge: None, publish: None, remote: None };
    assert!(worker.tick("sandbox").await?);
    for _ in 0..16 { driver.tick().await?; spaces.tick().await?; }
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["workspace_records"], json!([{ "execution": 0, "scope": 0, "workspace": workspace }]));
    let executions = report["executions"].as_array().ok_or("missing executions")?;
    assert_eq!(executions.len(), 1);
    assert_eq!(executions[0]["status"], "finished");
    Ok(())
}

fn nested_workflow(depth: usize, leaf: &str) -> String {
    let mut source = leaf.to_owned();
    for index in (0..depth).rev() {
        source = format!(
            "nodes:\n  child_{index}:\n    step: workflow\n    config:\n      workflow: |\n{}",
            source
                .lines()
                .map(|line| format!("        {line}\n"))
                .collect::<String>()
        );
    }
    source
}

async fn driver(
    pool: &PgPool,
    run: Uuid,
    name: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.into(),
        "depth".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

#[tokio::test]
#[ignore]
async fn nested_yaml_workflows_stop_at_depth_limit_without_runaway_starts_or_waits()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = nested_workflow(10, "nodes: {finish: {step: noop}}\n");
    let run = owner::start_yaml(pool, "depth", "root", &source, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "depth-owner").await?;
    for _ in 0..64 {
        owner.tick().await?;
        if projects::status(pool, "depth", run).await?.as_deref() != Some("running") {
            break;
        }
    }
    let all: Vec<String> =
        sqlx::query_scalar("SELECT status FROM flow.run WHERE project_id='depth'")
            .fetch_all(pool)
            .await?;
    assert_eq!(all.len(), 1 + scarlett_flow::limits::MAX_NESTED_RUN_DEPTH + 1);
    assert!(all.iter().all(|status| status == "failed"), "{all:?}");
    let waits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE state IN ('queued','running')")
            .fetch_one(pool)
            .await?;
    assert_eq!(waits, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn nested_yaml_workflows_at_depth_8_are_admitted() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = nested_workflow(10, "nodes: {finish: {step: noop}}\n");
    let run = owner::start_yaml(pool, "depth", "root", &source, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "depth-8-owner").await?;
    for _ in 0..64 {
        owner.tick().await?;
        if projects::status(pool, "depth", run).await?.as_deref() != Some("running") {
            break;
        }
    }
    let all: Vec<String> =
        sqlx::query_scalar("SELECT status FROM flow.run WHERE project_id='depth'")
            .fetch_all(pool)
            .await?;
    assert_eq!(all.len(), 1 + scarlett_flow::limits::MAX_NESTED_RUN_DEPTH + 1);
    assert!(all.iter().all(|status| status == "failed"), "{all:?}");
    let waits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE state IN ('queued','running')")
            .fetch_one(pool)
            .await?;
    assert_eq!(waits, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn nested_yaml_workflows_at_depth_9_are_rejected() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = nested_workflow(11, "nodes: {finish: {step: noop}}\n");
    let run = owner::start_yaml(pool, "depth", "root", &source, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "depth-9-owner").await?;
    for _ in 0..64 {
        owner.tick().await?;
        if projects::status(pool, "depth", run).await?.as_deref() != Some("running") {
            break;
        }
    }
    let all: Vec<String> =
        sqlx::query_scalar("SELECT status FROM flow.run WHERE project_id='depth'")
            .fetch_all(pool)
            .await?;
    assert_eq!(all.len(), 1 + scarlett_flow::limits::MAX_NESTED_RUN_DEPTH + 1);
    assert!(all.iter().all(|status| status == "failed"), "{all:?}");
    let waits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE state IN ('queued','running')")
            .fetch_one(pool)
            .await?;
    assert_eq!(waits, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn child_source_is_literal_but_its_input_belongs_to_the_parent() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = r#"nodes:
  child:
    step: workflow
    config:
      context:
        params: {answer: "${{ params.parent }}"}
      workflow: |
        nodes: {answer: {step: noop, config: {v: "${{ params.answer }}"}}}
"#;
    let run = owner::start_yaml(
        pool,
        "depth",
        "child-context",
        source,
        json!({"params":{"parent":"passed","answer":"wrong context"}}),
    )
    .await?;
    let (mut owner, _) = driver(pool, run, "context-owner").await?;
    for _ in 0..8 {
        owner.tick().await?;
        if projects::status(pool, "depth", run).await?.as_deref() != Some("running") {
            break;
        }
    }
    let report = owner::inspect(pool, "depth", run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"]["result"]["v"], "passed");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn named_and_pinned_children_cannot_import_a_different_projects_graph()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let child = owner::start_yaml(
        pool,
        "source",
        "prior",
        "nodes: {checked: {step: noop, config: {ok: true}}}",
        json!({}),
    )
    .await?;
    let digest: String =
        sqlx::query_scalar("SELECT encode(graph_digest,'hex') FROM flow.run WHERE run_id=$1")
            .bind(child)
            .fetch_one(pool)
            .await?;
    for (project, expected) in [("source", "success"), ("unrelated", "failed")] {
        for (field, key) in [("name", "prior"), ("graph_digest", digest.as_str())] {
            let yaml =
                format!("nodes: {{child: {{step: workflow, config: {{{field}: '{key}'}}}}}}");
            let run = owner::start_yaml(pool, project, field, &yaml, json!({})).await?;
            let (mut owner, shard) = driver(pool, run, field).await?;
            for _ in 0..8 {
                owner.tick().await?;
                if projects::status(pool, project, run).await?.as_deref() != Some("running") {
                    break;
                }
            }
            assert_eq!(
                projects::status(pool, project, run).await?.as_deref(),
                Some(expected),
                "{project}: {field}"
            );
            let children: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE parent_run=$1 AND graph_digest=decode($2,'hex')")
                .bind(run).bind(&digest).fetch_one(pool).await?;
            assert_eq!(children, i64::from(expected == "success"));
            super::expire(pool, shard).await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn duplicate_child_keys_do_not_start_twice_after_parent_takeover() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = nested_workflow(
        1,
        "nodes: {confirm: {step: ask, config: {question: 'Ready?'}}}\n",
    );
    let run = owner::start_yaml(pool, "depth", "same-child", &source, json!({})).await?;
    let (mut first, shard) = driver(pool, run, "parent-a").await?;
    for _ in 0..4 {
        first.tick().await?;
    }
    let child: Uuid = sqlx::query_scalar("SELECT run_id FROM flow.run WHERE parent_run=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "parent-b").await?;
    for _ in 0..3 {
        second.tick().await?;
    }
    let children: Vec<Uuid> = sqlx::query_scalar("SELECT run_id FROM flow.run WHERE parent_run=$1")
        .bind(run)
        .fetch_all(pool)
        .await?;
    assert_eq!(children, [child]);
    assert!(
        owner::answer(
            pool,
            "depth",
            StepKey {
                run_id: child,
                execution: 0,
                firing: 1,
                attempt: 1
            },
            json!(true)
        )
        .await?
    );
    for _ in 0..6 {
        second.tick().await?;
    }
    assert_eq!(
        projects::status(pool, "depth", run).await?.as_deref(),
        Some("success")
    );
    let waits: Vec<String> = sqlx::query_scalar("SELECT state FROM flow.step WHERE queue='wait'")
        .fetch_all(pool)
        .await?;
    assert_eq!(waits, ["done", "done"]);
    Ok(())
}
