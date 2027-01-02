use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

const PARALLEL: &str = include_str!("../../../scarlett-flow/examples/structured.yaml");

async fn member(stack: &Stack, name: &str) -> Result<Caller> {
    let project = stack.project(name).await?;
    Ok(Caller::token(&stack.token(&[project]).await?, project))
}

async fn create(stack: &Stack, caller: &Caller, source: &str) -> Result<String> {
    let version = stack.post(caller, "/api/v1/workflow-versions", &json!({
        "entrypoint": "workflow.yaml",
        "files": {"workflow.yaml": source},
        "workflow_dependencies": {},
    })).await?;
    ensure!(version.status == 201, "workflow version: {} {}", version.status, version.text);
    let run = stack.post(caller, "/api/v1/runs", &json!({
        "workflow_version_id": version.json["workflow_version_id"],
        "target": {"kind": "none"},
    })).await?;
    ensure!(run.status == 201, "run creation: {} {}", run.status, run.text);
    Ok(run.json["id"].as_str().context("expected a run ID")?.to_owned())
}

async fn finished(stack: &Stack, caller: &Caller, run: &str) -> Result<Value> {
    let path = format!("/api/v1/runs/{run}/state");
    for _ in 0..60 {
        let state = stack.get(caller, &path).await?;
        ensure!(state.status == 200, "run state: {} {}", state.status, state.text);
        match state.json["status"]["kind"].as_str() {
            Some("succeeded") => return Ok(state.json),
            Some("failed") => anyhow::bail!("workflow failed: {}", state.text),
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    anyhow::bail!("workflow did not finish")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn failed_incomplete_execution_preserves_root_diagnostic_in_conclusion() -> Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "incomplete-conclusion").await?;
    let run = create(&stack, &owner, "nodes: {work: {step: ask, config: {question: Ready}}}").await?;
    let id = scarlett_runtime::api_runs::ulid_to_uuid(run.parse()?);
    let result = scarlett_runtime::flow::store::codec::pack(
        &json!({"error": "Root failure"}).to_string(),
    )?;
    let changed = sqlx::query("UPDATE flow.run SET status = 'failed', result = $2, finished_at = clock_timestamp() WHERE run_id = $1 AND status IN ('running', 'waiting-budget')")
        .bind(id).bind(result).execute(stack.pool()).await?;
    ensure!(changed.rows_affected() == 1, "run was not active");
    let state = stack.get(&owner, &format!("/api/v1/runs/{run}/state")).await?;
    ensure!(state.status == 200, "run state: {} {}", state.status, state.text);
    assert_eq!(state.json["conclusion"]["failure"]["reason"], "workflow_error");
    assert_eq!(state.json["conclusion"]["failure"]["detail"]["message"],
        "Root failure; execution 0 did not finish");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn parallel_workflow_projects_distinct_child_executions() -> Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "parallel-projection").await?;
    let run = create(&stack, &owner, PARALLEL).await?;
    let state = finished(&stack, &owner, &run).await?;
    let stages = &state["stages"];
    assert_eq!(stages["double@1"]["parallel_branch_id"], "split@1:0");
    assert_eq!(stages["delta@1"]["parallel_branch_id"], "split@1:1");
    assert_eq!(stages["combine@1"]["output"], 42);
    assert!(stages["combine@1"]["parallel_branch_id"].is_null());
    let list = stack.get(&owner, &format!("/api/v1/runs/{run}/stages")).await?;
    ensure!(list.status == 200, "stage list: {} {}", list.status, list.text);
    let rows = list.json["data"].as_array().context("expected stage rows")?;
    let stage = |id: &str| rows.iter().find(|row| row["id"] == id).context("missing stage");
    assert_eq!(stage("split@1")?["handler"], "parallel");
    for (id, index) in [("double@1", 0), ("delta@1", 1)] {
        assert_eq!(stage(id)?["parallel_group_id"], "split@1");
        assert_eq!(stage(id)?["parallel_branch_index"], index);
    }
    assert!(stage("combine@1")?.get("parallel_group_id").is_none());
    let slot = scarlett_runtime::api_runs::stages::branch_slot;
    assert_eq!(slot("branch:fan@7:2:review"), Some((7, 2)));
    assert_eq!(slot("branch:fan@7:no:review"), None);
    assert_eq!(slot("fan@7:2:review"), None);
    let mut found = false;
    for firing in 1..=16 {
        let path = format!("/api/v1/runs/{run}/stages/branch%3Asplit%40{firing}%3A0%3Adouble/context-window");
        let response = stack.get(&owner, &path).await?;
        if response.status == 200 {
            assert_eq!(response.json["stage_id"], "double@1");
            found = true;
        } else {
            assert_eq!(response.status, 404);
        }
    }
    assert!(found, "branch firing did not resolve");
    let invalid = stack.get(&owner, &format!("/api/v1/runs/{run}/stages/branch%3Asplit%402%3Ano%3Adouble/context-window")).await?;
    assert_eq!(invalid.status, 404);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn large_stage_output_is_downloadable_by_reference_only_in_its_project() -> Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "output-owner").await?;
    let other = member(&stack, "output-other").await?;
    let seed = "stage output ".repeat(170);
    let expected = seed.repeat(32);
    let mut source = format!(r#"version: scarlett/v1
name: output
when:
  manual: {{}}
steps:
  - id: small
    set:
      output: greeting
      value: "'hello'"
  - id: seed
    set:
      output: part0
      value: "'{seed}'"
"#);
    for index in 1..=5 {
        let previous = index - 1;
        source.push_str(&format!(r#"  - id: expand{index}
    set:
      output: part{index}
      value: "concat($part{previous}, $part{previous})"
"#));
    }
    let run = create(&stack, &owner, &source).await?;
    let state = finished(&stack, &owner, &run).await?;
    assert_eq!(state["stages"]["small@1"]["output"], "hello");
    let large = &state["stages"]["expand5@1"];
    let hash = large["output"].as_str().and_then(|value| value.strip_prefix("blob://sha256/"))
        .context("expected a content-addressed reference instead of inline output")?;
    let body = serde_json::to_vec(&expected)?;
    assert_eq!(large["output_bytes"], body.len());
    let path = format!("/api/v1/runs/{run}/blobs/{hash}");
    let blob = stack.get(&owner, &path).await?;
    assert_eq!(blob.status, 200);
    assert_eq!(blob.bytes, body);
    assert_eq!(stack.get(&other, &path).await?.status, 404);
    let renewed = finished(&stack, &owner, &run).await?;
    assert_eq!(renewed["stages"]["expand5@1"]["output"], large["output"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn artifact_warning_is_coalesced_and_only_reported_for_oversized_matches() -> Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "artifact-warning").await?;
    let source = "version: scarlett/v1\nname: artifacts\nwhen:\n  manual: {}\nsteps:\n  - id: write\n    run: truncate -s 10485761 first.dat second.dat\n";
    let version = stack.post(&owner, "/api/v1/workflow-versions", &json!({
        "entrypoint": "workflow.yaml", "files": {"workflow.yaml": source},
        "workflow_dependencies": {},
    })).await?;
    ensure!(version.status == 201, "workflow version: {} {}", version.status, version.text);
    for (selection, expected) in [(vec!["*.dat"], true), (vec!["*.txt"], false), (vec![], false)] {
        let created = stack.post(&owner, "/api/v1/runs", &json!({
            "workflow_version_id": version.json["workflow_version_id"],
            "target": {"kind": "none"}, "args": {"artifact_include": selection},
        })).await?;
        ensure!(created.status == 201, "run creation: {} {}", created.status, created.text);
        let run = created.json["id"].as_str().context("expected run ID")?;
        let state = finished(&stack, &owner, run).await?;
        let checkpoints = state["checkpoints"].as_array().context("expected checkpoints")?;
        let warnings: Vec<_> = checkpoints.iter().filter_map(|entry| entry["checkpoint"]["artifact_warning"].as_str()).collect();
        assert_eq!(warnings, if expected { vec!["all_matches_oversized"] } else { vec![] });
        assert!(state["artifacts"].as_array().context("expected artifacts")?.is_empty());
    }
    Ok(())
}
