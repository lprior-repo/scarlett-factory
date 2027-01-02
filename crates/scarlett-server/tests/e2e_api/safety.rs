use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::e2e_support::{Caller, Reply, Stack};

const PROVIDER: &str = "scripted";
const WAIT: Duration = Duration::from_secs(60);

fn manifest() -> Value {
    json!({"version":1,"cwd":"/work","target":{"path":"e2e.yaml"},"workflows":{"e2e.yaml":{"source":"version: scarlett/v1\nname: e2e\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n","files":{}}}})
}

async fn status_of(stack: &Stack, who: &Caller, run: &str) -> anyhow::Result<String> {
    let call = stack.get(who, &format!("/api/v1/runs/{run}")).await?;
    anyhow::ensure!(call.status == 200, "{} {}", call.status, call.text);
    Ok(call.json["lifecycle"]["status"]["kind"]
        .as_str()
        .unwrap_or("?")
        .to_owned())
}

async fn until(stack: &Stack, who: &Caller, run: &str, wanted: &[&str]) -> anyhow::Result<String> {
    let deadline = Instant::now() + WAIT;
    loop {
        let kind = status_of(stack, who, run).await?;
        if wanted.contains(&kind.as_str()) {
            return Ok(kind);
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "run {run} stayed {kind}, wanted {wanted:?}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn start_run(stack: &Stack, who: &Caller) -> anyhow::Result<String> {
    let call = stack.post(who, "/api/v1/runs", &manifest()).await?;
    anyhow::ensure!(
        matches!(call.status, 200 | 201),
        "{} {}",
        call.status,
        call.text
    );
    Ok(call.json["id"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn an_accepted_run_api_run_really_finishes() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("finish").await?;
    let token = stack.token(&[project]).await?;
    let who = Caller::token(&token, project);
    let run = start_run(&stack, &who).await?;
    let kind = until(&stack, &who, &run, &["succeeded", "failed", "dead"]).await?;
    anyhow::ensure!(kind == "succeeded", "a start-to-exit graph ended as {kind}");
    let removed = stack.delete(&who, &format!("/api/v1/runs/{run}")).await?;
    anyhow::ensure!(
        matches!(removed.status, 200 | 204),
        "delete after finish: {} {}",
        removed.status,
        removed.text
    );
    let gone = stack.get(&who, &format!("/api/v1/runs/{run}")).await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.status);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn run_api_runs_pause_resume_cancel_and_refuse_other_projects() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let mine = stack.project("control-a").await?;
    let other = stack.project("control-b").await?;
    let owner = Caller::token(&stack.token(&[mine]).await?, mine);
    let stranger = Caller::token(&stack.token(&[other]).await?, other);
    let run = start_run(&stack, &owner).await?;
    let mut failures = Vec::new();
    for action in ["pause", "unpause", "cancel", "approve"] {
        let path = format!("/api/v1/runs/{run}/{action}");
        let foreign = stack.post(&stranger, &path, &json!({})).await?;
        let absent = stack
            .post(&stranger, &path.replace(&run, "no-such-run"), &json!({}))
            .await?;
        if foreign.status != 404 || absent.status != 404 {
            failures.push(format!(
                "{action} from another project: {} vs missing {}",
                foreign.status, absent.status
            ));
        }
    }
    let paused = stack
        .post(&owner, &format!("/api/v1/runs/{run}/pause"), &json!({}))
        .await?;
    if paused.status == 200 {
        let kind = status_of(&stack, &owner, &run).await?;
        if !matches!(kind.as_str(), "paused" | "succeeded" | "failed") {
            failures.push(format!("after pause the run is {kind}"));
        }
        let resumed = stack
            .post(&owner, &format!("/api/v1/runs/{run}/unpause"), &json!({}))
            .await?;
        if !matches!(resumed.status, 200 | 409) {
            failures.push(format!(
                "unpause answered {} {}",
                resumed.status, resumed.text
            ));
        }
    } else if !matches!(paused.status, 409) {
        failures.push(format!("pause answered {} {}", paused.status, paused.text));
    }
    let second = start_run(&stack, &owner).await?;
    let cancelled = stack
        .post(&owner, &format!("/api/v1/runs/{second}/cancel"), &json!({}))
        .await?;
    if !matches!(cancelled.status, 200 | 202 | 409) {
        failures.push(format!(
            "cancel answered {} {}",
            cancelled.status, cancelled.text
        ));
    }
    let kind = until(&stack, &owner, &second, &["succeeded", "failed", "dead"]).await;
    if kind.is_err() {
        failures.push(format!(
            "a cancelled run never settled: {}",
            kind.unwrap_err()
        ));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

async fn register_provider(stack: &Stack) -> anyhow::Result<()> {
    let call = stack
        .post(
            &Caller::local(),
            "/web/config/custom-providers",
            &json!({"name":PROVIDER,"url":stack.provider().base(),"apiKey":"scripted-key","models":["scripted"]}),
        )
        .await?;
    anyhow::ensure!(call.status == 200, "{} {}", call.status, call.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn an_approved_tool_call_runs_once_even_when_approved_again_after_a_restart()
-> anyhow::Result<()> {
    let mut stack = Stack::start().await?;
    register_provider(&stack).await?;
    let project = stack.project("approve-once").await?;
    let token = stack.token(&[project]).await?;
    let who = Caller::token(&token, project);
    let agent = json!({"id":"once-agent","name":"once","instructions":"Use the tool.","model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true,
        "tools":{"list-available-workflows":{"description":"Lists workflows","requireApproval":true}}});
    let saved = stack.post(&who, "/api/stored/agents", &agent).await?;
    anyhow::ensure!(saved.status == 200, "{}", saved.text);
    stack
        .provider()
        .script([Reply::tool("list-available-workflows", json!({}))]);
    let streamed = stack
        .post(
            &who,
            "/api/agents/once-agent/stream",
            &json!({"messages":[{"role":"user","content":"go"}]}),
        )
        .await?;
    anyhow::ensure!(streamed.status == 200, "{}", streamed.text);
    let waiting = stack
        .get(&who, "/api/agents/once-agent/suspended-runs")
        .await?;
    let run = waiting
        .text
        .split("\"runId\":\"")
        .nth(1)
        .and_then(|t| t.split('"').next())
        .unwrap_or_default()
        .to_owned();
    let call = waiting
        .text
        .split("\"toolCallId\":\"")
        .nth(1)
        .and_then(|t| t.split('"').next())
        .unwrap_or_default()
        .to_owned();
    anyhow::ensure!(
        !run.is_empty() && !call.is_empty(),
        "no suspended run: {}",
        waiting.text
    );
    let binding = waiting.json.pointer("/runs/0/toolCalls/0/approvalBinding")
        .ok_or_else(|| anyhow::anyhow!("missing pending binding: {}", waiting.text))?;
    let approval = json!({"runId":run,"toolCallId":call,"approvalBinding":binding});
    stack.provider().script([Reply::text("done once")]);
    let first = stack
        .post(&who, "/api/agents/once-agent/approve-tool-call", &approval)
        .await?;
    anyhow::ensure!(first.status == 200, "{} {}", first.status, first.text);
    let model_calls = stack.provider().requests().len();
    stack.restart().await?;
    stack.provider().script([Reply::text("must not run again")]);
    let again = stack
        .post(&who, "/api/agents/once-agent/approve-tool-call", &approval)
        .await?;
    anyhow::ensure!(
        stack.provider().requests().len() == model_calls,
        "a second approval resumed the run again ({} {})",
        again.status,
        again.text
    );
    anyhow::ensure!(again.status != 500, "{}", again.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn a_schedule_that_falls_due_while_the_server_is_down_fires_once_after_restart()
-> anyhow::Result<()> {
    let mut stack = Stack::start().await?;
    register_provider(&stack).await?;
    let project = stack.project("down-fire").await?;
    let token = stack.token(&[project]).await?;
    let who = Caller::token(&token, project);
    let agent = json!({"id":"down-agent","name":"down","instructions":"Answer.","model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true});
    anyhow::ensure!(stack.post(&who, "/api/stored/agents", &agent).await?.status == 200);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let created = stack
        .post(
            &who,
            "/api/schedules",
            &json!({"id":"down","agentId":"down-agent","prompt":"wake","runAt":now + 4_000}),
        )
        .await?;
    anyhow::ensure!(created.status == 200, "{} {}", created.status, created.text);
    let id = created.json["id"].as_str().unwrap_or_default().to_owned();
    stack.stop();
    tokio::time::sleep(Duration::from_secs(6)).await;
    stack.provider().script([Reply::text("woke")]);
    stack.restart().await?;
    let deadline = Instant::now() + WAIT;
    loop {
        let triggers = stack
            .get(&who, &format!("/api/schedules/{id}/triggers"))
            .await?;
        if triggers.json["triggers"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        {
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "the due schedule never fired: {}",
            triggers.text
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    anyhow::ensure!(
        stack.provider().requests().len() == 1,
        "{} model calls",
        stack.provider().requests().len()
    );
    Ok(())
}
