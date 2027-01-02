use std::time::{Duration, Instant};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::e2e_support::{Call, Caller, Reply, Stack};

pub(crate) const PROVIDER: &str = "scripted";
const WAIT: Duration = Duration::from_secs(45);

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

pub(crate) fn events(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str(data.trim()).ok())
        .collect()
}

fn find_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    match value {
        Value::Object(map) => map
            .get(key)
            .and_then(Value::as_str)
            .or_else(|| map.values().find_map(|inner| find_text(inner, key))),
        Value::Array(items) => items.iter().find_map(|inner| find_text(inner, key)),
        _ => None,
    }
}

pub(crate) async fn register_provider(stack: &Stack) -> anyhow::Result<()> {
    let call = stack
        .post(
            &Caller::local(),
            "/web/config/custom-providers",
            &json!({"name":PROVIDER,"url":stack.provider().base(),"apiKey":"scripted-key","models":["scripted"]}),
        )
        .await?;
    anyhow::ensure!(
        matches!(call.status, 200 | 201),
        "provider registration: {} {}",
        call.status,
        call.text
    );
    Ok(())
}

pub(crate) async fn publish_agent(
    stack: &Stack,
    caller: &Caller,
    id: &str,
    extra: Value,
) -> anyhow::Result<Value> {
    let mut body = json!({
        "id":id,"name":id,"instructions":"Answer briefly.",
        "model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true
    });
    if let (Some(target), Some(source)) = (body.as_object_mut(), extra.as_object()) {
        target.extend(source.clone());
    }
    let call = stack.post(caller, "/api/stored/agents", &body).await?;
    expect(&call, 200, "create agent")?;
    anyhow::ensure!(call.json["id"] == id, "agent id echoed: {}", call.text);
    Ok(call.json)
}

macro_rules! eventually {
    ($what:expr, $probe:expr) => {{
        let deadline = Instant::now() + WAIT;
        loop {
            let found: Option<Value> = $probe;
            if let Some(value) = found {
                break value;
            }
            anyhow::ensure!(Instant::now() < deadline, "timed out waiting for {}", $what);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }};
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_chats_streams_approves_a_tool_and_resumes_after_restart() -> anyhow::Result<()> {
    let mut stack = Stack::start().await?;
    register_provider(&stack).await?;
    let mine = stack.project("agent-owner").await?;
    let other = stack.project("agent-other").await?;
    let owner = Caller::project(mine);
    let stranger = Caller::project(other);
    publish_agent(
        &stack,
        &owner,
        "e2e-agent",
        json!({"tools":{"list-available-workflows":{"description":"Lists workflows","requireApproval":true}}}),
    )
    .await?;

    let missing = stack.get(&stranger, "/api/stored/agents/e2e-agent").await?;
    let absent = stack
        .get(&stranger, "/api/stored/agents/never-existed")
        .await?;
    expect(&missing, 404, "agent from another project")?;
    anyhow::ensure!(
        missing.json == absent.json,
        "foreign id and missing id must answer alike: {} vs {}",
        missing.text,
        absent.text
    );
    let hidden = stack
        .post(
            &stranger,
            "/api/agents/e2e-agent/generate",
            &json!({"messages":[{"role":"user","content":"hi"}]}),
        )
        .await?;
    expect(&hidden, 404, "generate with another project's agent")?;

    stack
        .provider()
        .script([Reply::text("hello from the script")]);
    let messages = json!({"messages":[{"role":"user","content":"say hello"}]});
    let answer = stack
        .post(&owner, "/api/agents/e2e-agent/generate", &messages)
        .await?;
    expect(&answer, 200, "generate")?;
    anyhow::ensure!(
        answer.json["text"] == "hello from the script",
        "generate text: {}",
        answer.text
    );
    let signed_out = stack
        .post(
            &Caller::Anonymous,
            "/api/agents/e2e-agent/generate",
            &messages,
        )
        .await?;
    expect(&signed_out, 401, "generate without sign-in")?;

    stack
        .provider()
        .script([Reply::text("streamed words arrive")]);
    let streamed = stack
        .post(&owner, "/api/agents/e2e-agent/stream", &messages)
        .await?;
    expect(&streamed, 200, "stream")?;
    anyhow::ensure!(
        streamed.text.contains("streamed") && streamed.text.contains("data:"),
        "stream body: {}",
        streamed.text
    );

    stack
        .provider()
        .script([Reply::tool("list-available-workflows", json!({}))]);
    let suspended = stack
        .post(
            &owner,
            "/api/agents/e2e-agent/stream",
            &json!({"messages":[{"role":"user","content":"list workflows"}]}),
        )
        .await?;
    expect(&suspended, 200, "stream that needs approval")?;
    let frames = events(&suspended.text);
    anyhow::ensure!(
        frames.iter().any(|frame| frame["type"]
            .as_str()
            .is_some_and(|kind| kind.contains("approval"))),
        "no approval event in {}",
        suspended.text
    );
    let waiting = stack
        .get(&owner, "/api/agents/e2e-agent/suspended-runs")
        .await?;
    expect(&waiting, 200, "suspended runs")?;
    let run_id = find_text(&waiting.json, "runId")
        .or_else(|| frames.iter().find_map(|frame| find_text(frame, "runId")))
        .ok_or_else(|| anyhow::anyhow!("no suspended run id: {}", waiting.text))?
        .to_owned();
    let tool_call = find_text(&waiting.json, "toolCallId")
        .or_else(|| {
            frames
                .iter()
                .find_map(|frame| find_text(frame, "toolCallId"))
        })
        .ok_or_else(|| anyhow::anyhow!("no tool call id: {}", waiting.text))?
        .to_owned();

    stack.restart().await?;
    let again = stack
        .get(&owner, "/api/agents/e2e-agent/suspended-runs")
        .await?;
    expect(&again, 200, "suspended runs after restart")?;
    anyhow::ensure!(
        again.text.contains(&run_id),
        "run {run_id} lost across restart: {}",
        again.text
    );

    stack
        .provider()
        .script([Reply::text("approved and finished")]);
    let binding = again.json.pointer("/runs/0/toolCalls/0/approvalBinding")
        .ok_or_else(|| anyhow::anyhow!("missing binding after restart: {}", again.text))?;
    let approval = json!({"runId":run_id,"toolCallId":tool_call,"approvalBinding":binding});
    let foreign = stack
        .post(
            &stranger,
            "/api/agents/e2e-agent/approve-tool-call",
            &approval,
        )
        .await?;
    expect(&foreign, 404, "approve from another project")?;
    let approved = stack
        .post(&owner, "/api/agents/e2e-agent/approve-tool-call", &approval)
        .await?;
    expect(&approved, 200, "approve tool call")?;
    anyhow::ensure!(
        approved.text.contains("approved and finished"),
        "approval did not resume the run: {}",
        approved.text
    );
    let left = stack
        .get(&owner, "/api/agents/e2e-agent/suspended-runs")
        .await?;
    anyhow::ensure!(
        !left.text.contains(&run_id),
        "run still suspended after approval: {}",
        left.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn workflow_runs_cancels_and_keeps_its_logs_across_restart() -> anyhow::Result<()> {
    let mut stack = Stack::start().await?;
    let mine = stack.project("workflow-owner").await?;
    let other = stack.project("workflow-other").await?;
    let owner = Caller::project(mine);
    let stranger = Caller::project(other);
    let quick = json!({
        "id":"e2e-greeting",
        "inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},
        "outputSchema":{"type":"object","properties":{"greeting":{"type":"string"}},"required":["greeting"]},
        "graph":[{"type":"mapping","id":"format","mapConfig":json!({"greeting":{"template":"Hello, ${initData.name}!"}}).to_string()}]
    });
    let saved = stack.post(&owner, "/api/stored/workflows", &quick).await?;
    expect(&saved, 200, "save workflow")?;
    let created = stack
        .post(
            &owner,
            "/api/workflows/e2e-greeting/create-run?runId=run-quick",
            &json!({}),
        )
        .await?;
    expect(&created, 200, "create run")?;
    let started = stack
        .post(
            &owner,
            "/api/workflows/e2e-greeting/start?runId=run-quick",
            &json!({"inputData":{"name":"Ada"}}),
        )
        .await?;
    expect(&started, 200, "start run")?;
    let detail = stack
        .get(&owner, "/api/workflows/e2e-greeting/runs/run-quick")
        .await?;
    expect(&detail, 200, "run detail")?;
    anyhow::ensure!(
        detail.json["status"] == "success",
        "status: {}",
        detail.text
    );
    anyhow::ensure!(
        detail.json["result"] == json!({"greeting":"Hello, Ada!"}),
        "result: {}",
        detail.text
    );
    let foreign = stack
        .get(&stranger, "/api/workflows/e2e-greeting/runs/run-quick")
        .await?;
    let absent = stack
        .get(&stranger, "/api/workflows/e2e-greeting/runs/never-ran")
        .await?;
    expect(&foreign, 404, "run from another project")?;
    anyhow::ensure!(
        foreign.json == absent.json,
        "{} vs {}",
        foreign.text,
        absent.text
    );
    let signed_out = stack
        .get(
            &Caller::Anonymous,
            "/api/workflows/e2e-greeting/runs/run-quick",
        )
        .await?;
    expect(&signed_out, 401, "run detail without sign-in")?;

    let slow = json!({
        "id":"e2e-slow","inputSchema":{"type":"object"},"outputSchema":{"type":"object"},
        "graph":[{"type":"sleep","id":"long-pause","duration":120}]
    });
    expect(
        &stack.post(&owner, "/api/stored/workflows", &slow).await?,
        200,
        "save slow workflow",
    )?;
    expect(
        &stack
            .post(
                &owner,
                "/api/workflows/e2e-slow/create-run?runId=run-slow",
                &json!({}),
            )
            .await?,
        200,
        "create slow run",
    )?;
    let running = async {
        stack
            .post(
                &owner,
                "/api/workflows/e2e-slow/start?runId=run-slow",
                &json!({"inputData":{}}),
            )
            .await
    };
    let canceller = async {
        eventually!("slow run to be running", {
            let call = stack
                .get(&owner, "/api/workflows/e2e-slow/runs/run-slow")
                .await?;
            (call.status == 200 && call.json["status"] == "running").then_some(call.json)
        });
        let foreign = stack
            .post(
                &stranger,
                "/api/workflows/e2e-slow/runs/run-slow/cancel",
                &json!({}),
            )
            .await?;
        expect(&foreign, 404, "cancel from another project")?;
        stack
            .post(
                &owner,
                "/api/workflows/e2e-slow/runs/run-slow/cancel",
                &json!({}),
            )
            .await
    };
    let (_, cancelled) = tokio::join!(running, canceller);
    expect(&cancelled?, 200, "cancel run")?;
    let after = eventually!("run to show canceled", {
        let call = stack
            .get(&owner, "/api/workflows/e2e-slow/runs/run-slow")
            .await?;
        (call.json["status"] == "canceled").then_some(call.json)
    });
    anyhow::ensure!(after["status"] == "canceled", "{after}");

    stack.restart().await?;
    let reread = stack
        .get(&owner, "/api/workflows/e2e-slow/runs/run-slow")
        .await?;
    expect(&reread, 200, "canceled run after restart")?;
    anyhow::ensure!(reread.json["status"] == "canceled", "{}", reread.text);
    let listed = stack.get(&owner, "/api/workflows/e2e-slow/runs").await?;
    expect(&listed, 200, "run list")?;
    anyhow::ensure!(listed.text.contains("run-slow"), "{}", listed.text);
    let logs = stack.get(&owner, "/api/logs?runId=run-slow").await?;
    expect(&logs, 200, "run logs")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn run_blob_and_artifact_content_round_trip() -> anyhow::Result<()> {
    use sha2::{Digest as _, Sha256};
    let stack = Stack::start().await?;
    let mine = stack.project("artifact-owner").await?;
    let other = stack.project("artifact-other").await?;
    let token = stack.token(&[mine]).await?;
    let owner = Caller::token(&token, mine);
    let run = stack
        .post(
            &owner,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"e2e.yaml"},"workflows":{"e2e.yaml":{"source":"version: scarlett/v1\nname: e2e\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n","files":{}}}}),
        )
        .await?;
    anyhow::ensure!(
        matches!(run.status, 200 | 201),
        "create run: {} {}",
        run.status,
        run.text
    );
    let run_id = run.json["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("run id: {}", run.text))?
        .to_owned();
    let payload = b"artifact bytes \x00\x01\xfe".to_vec();
    let digest = format!("{:x}", Sha256::digest(&payload));

    let stored = stack
        .send(
            &owner,
            "POST",
            &format!("/api/v1/runs/{run_id}/blobs"),
            Some(payload.clone()),
            "application/octet-stream",
            &[],
        )
        .await?;
    expect(&stored, 200, "write blob")?;
    let hash = stored.json["id"]
        .as_str()
        .or_else(|| stored.json["blob_hash"].as_str())
        .ok_or_else(|| anyhow::anyhow!("blob hash: {}", stored.text))?
        .to_owned();
    let read = stack
        .get(&owner, &format!("/api/v1/runs/{run_id}/blobs/{hash}"))
        .await?;
    expect(&read, 200, "read blob")?;
    anyhow::ensure!(read.bytes == payload, "blob bytes differ");
    let stranger_token = stack.token(&[other]).await?;
    let foreign = stack
        .get(
            &Caller::token(&stranger_token, other),
            &format!("/api/v1/runs/{run_id}/blobs/{hash}"),
        )
        .await?;
    expect(&foreign, 404, "blob from another project")?;
    let signed_out = stack
        .get(
            &Caller::Anonymous,
            &format!("/api/v1/runs/{run_id}/blobs/{hash}"),
        )
        .await?;
    anyhow::ensure!(
        matches!(signed_out.status, 401 | 403),
        "blob without sign-in: {}",
        signed_out.status
    );

    let run_uuid: Uuid = run_id.parse().unwrap_or_else(|_| Uuid::nil());
    let worker = stack.worker_token(run_uuid, &[mine]).await?;
    let worker = Caller::token(&worker, mine);
    let path = format!("/api/v1/runs/{run_id}/artifacts/content/{digest}");
    for attempt in ["first upload", "repeat upload"] {
        let put = stack
            .send(
                &worker,
                "PUT",
                &path,
                Some(payload.clone()),
                "application/octet-stream",
                &[],
            )
            .await?;
        expect(&put, 204, attempt)?;
    }
    let wrong = format!("/api/v1/runs/{run_id}/artifacts/content/{}", "0".repeat(64));
    let mismatch = stack
        .send(
            &worker,
            "PUT",
            &wrong,
            Some(payload.clone()),
            "application/octet-stream",
            &[],
        )
        .await?;
    expect(&mismatch, 400, "digest mismatch")?;
    let listing = stack
        .get(&owner, &format!("/api/v1/runs/{run_id}/artifacts"))
        .await?;
    expect(&listing, 200, "artifact listing")?;
    let download = stack
        .get(&owner, &format!("/api/v1/runs/{run_id}/artifacts/download"))
        .await?;
    anyhow::ensure!(
        download.status == 200,
        "artifact download: {} {}",
        download.status,
        download.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn schedule_fires_exactly_once() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    register_provider(&stack).await?;
    let mine = stack.project("schedule-owner").await?;
    let other = stack.project("schedule-other").await?;
    let owner = Caller::project(mine);
    let stranger = Caller::project(other);
    publish_agent(&stack, &owner, "e2e-scheduled", json!({})).await?;
    stack.provider().script([Reply::text("scheduled answer")]);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let created = stack
        .post(&owner, "/api/schedules", &json!({"id":"once","agentId":"e2e-scheduled","prompt":"run now","runAt":now_ms + 3_000}))
        .await?;
    expect(&created, 200, "create schedule")?;
    let id = created.json["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("{}", created.text))?
        .to_owned();
    anyhow::ensure!(
        created.json["nextFireAt"] == now_ms + 3_000,
        "{}",
        created.text
    );
    let hidden = stack
        .get(&stranger, &format!("/api/schedules/{id}"))
        .await?;
    expect(&hidden, 404, "schedule from another project")?;
    expect(
        &stack
            .get(&Caller::Anonymous, &format!("/api/schedules/{id}"))
            .await?,
        401,
        "schedule without sign-in",
    )?;

    let triggers = format!("/api/schedules/{id}/triggers");
    eventually!("the schedule to fire", {
        let call = stack.get(&owner, &triggers).await?;
        call.json["triggers"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
            .then_some(call.json)
    });
    tokio::time::sleep(Duration::from_secs(8)).await;
    let settled = stack.get(&owner, &triggers).await?;
    let count = settled.json["triggers"].as_array().map_or(0, Vec::len);
    anyhow::ensure!(
        count == 1,
        "expected exactly one trigger, got {count}: {}",
        settled.text
    );
    anyhow::ensure!(
        stack.provider().requests().len() == 1,
        "expected exactly one model call, got {}",
        stack.provider().requests().len()
    );
    let paused = stack
        .post(&owner, &format!("/api/schedules/{id}/pause"), &json!({}))
        .await?;
    expect(&paused, 200, "pause schedule")?;
    expect(
        &stack
            .delete(&owner, &format!("/api/schedules/{id}"))
            .await?,
        200,
        "delete schedule",
    )?;
    expect(
        &stack.get(&owner, &format!("/api/schedules/{id}")).await?,
        404,
        "deleted schedule",
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_experiment_and_scores_round_trip() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let mine = stack.project("dataset-owner").await?;
    let other = stack.project("dataset-other").await?;
    let owner = Caller::project(mine);
    let stranger = Caller::project(other);
    let dataset = stack
        .post(
            &owner,
            "/api/datasets",
            &json!({"name":"capitals","description":"e2e"}),
        )
        .await?;
    expect(&dataset, 200, "create dataset")?;
    let id = dataset.json["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("{}", dataset.text))?
        .to_owned();
    anyhow::ensure!(dataset.json["name"] == "capitals", "{}", dataset.text);
    let foreign = stack.get(&stranger, &format!("/api/datasets/{id}")).await?;
    let absent = stack.get(&stranger, "/api/datasets/never-existed").await?;
    expect(&foreign, 404, "dataset from another project")?;
    anyhow::ensure!(
        foreign.json == absent.json,
        "{} vs {}",
        foreign.text,
        absent.text
    );
    expect(
        &stack
            .get(&Caller::Anonymous, &format!("/api/datasets/{id}"))
            .await?,
        401,
        "dataset without sign-in",
    )?;

    let item = stack
        .post(
            &owner,
            &format!("/api/datasets/{id}/items"),
            &json!({"input":{"question":"capital of France"},"groundTruth":{"answer":"Paris"}}),
        )
        .await?;
    expect(&item, 200, "add item")?;
    let item_id = item.json["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("{}", item.text))?
        .to_owned();
    let items = stack
        .get(&owner, &format!("/api/datasets/{id}/items"))
        .await?;
    expect(&items, 200, "list items")?;
    anyhow::ensure!(items.text.contains(&item_id), "{}", items.text);

    let experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{id}/experiments"),
            &json!({"start":false,"name":"baseline"}),
        )
        .await?;
    anyhow::ensure!(
        matches!(experiment.status, 200 | 201 | 202),
        "create experiment: {} {}",
        experiment.status,
        experiment.text
    );
    let experiment_id = experiment.json["id"]
        .as_str()
        .or_else(|| experiment.json["experimentId"].as_str())
        .ok_or_else(|| anyhow::anyhow!("{}", experiment.text))?
        .to_owned();
    let results = format!("/api/datasets/{id}/experiments/{experiment_id}/results");
    let submitted = stack
        .post(
            &owner,
            &results,
            &json!({"itemId":item_id,"output":{"answer":"Paris"}}),
        )
        .await?;
    expect(&submitted, 200, "submit result")?;
    anyhow::ensure!(
        submitted.json["groundTruth"] == json!({"answer":"Paris"}),
        "{}",
        submitted.text
    );
    let finalized = stack
        .post(
            &owner,
            &format!("/api/datasets/{id}/experiments/{experiment_id}/finalize"),
            &json!({"status":"completed"}),
        )
        .await?;
    expect(&finalized, 200, "finalize experiment")?;
    let detail = stack
        .get(
            &owner,
            &format!("/api/datasets/{id}/experiments/{experiment_id}"),
        )
        .await?;
    expect(&detail, 200, "experiment detail")?;
    anyhow::ensure!(detail.json["status"] == "completed", "{}", detail.text);
    let hidden = stack
        .get(
            &stranger,
            &format!("/api/datasets/{id}/experiments/{experiment_id}"),
        )
        .await?;
    expect(&hidden, 404, "experiment from another project")?;

    let score = json!({"score":{
        "runId":experiment_id,"scorerId":"exact-match","entityId":item_id,"entityType":"EXPERIMENT",
        "source":"TEST","score":1.0,"reason":"identical","input":{"question":"capital of France"},"output":{"answer":"Paris"}
    }});
    expect(
        &stack.post(&owner, "/api/scores", &score).await?,
        200,
        "save score",
    )?;
    let by_scorer = stack.get(&owner, "/api/scores/scorer/exact-match").await?;
    expect(&by_scorer, 200, "scores by scorer")?;
    let listed = by_scorer.json["scores"].as_array().map_or(0, Vec::len);
    anyhow::ensure!(
        listed == 1 && by_scorer.json["scores"][0]["score"] == 1.0,
        "{}",
        by_scorer.text
    );
    let leaked = stack
        .get(&stranger, "/api/scores/scorer/exact-match")
        .await?;
    anyhow::ensure!(
        leaked.status == 200 && leaked.json["scores"].as_array().is_some_and(Vec::is_empty),
        "scores leaked to another project: {} {}",
        leaked.status,
        leaked.text
    );
    expect(
        &stack.delete(&owner, &format!("/api/datasets/{id}")).await?,
        200,
        "delete dataset",
    )?;
    expect(
        &stack.get(&owner, &format!("/api/datasets/{id}")).await?,
        404,
        "deleted dataset",
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes, disposable loopback SCARLETT_PG_TEST_URL and the cost routes from train/costcontrol"]
async fn budget_stops_a_model_call() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    register_provider(&stack).await?;
    let mine = stack.project("cost-owner").await?;
    let other = stack.project("cost-other").await?;
    let owner = Caller::project(mine);
    let budgets = format!("/web/factory/projects/{mine}/cost-budgets");
    let listed = stack.get(&owner, &budgets).await?;
    expect(&listed, 200, "list budgets")?;
    let key = [("idempotency-key", "e2e-budget-1")];
    let body = json!({"tier":"cheap","unit":"calls","period":"daily","limit":"1"})
        .to_string()
        .into_bytes();
    let created = stack
        .send(
            &owner,
            "POST",
            &budgets,
            Some(body.clone()),
            "application/json",
            &key,
        )
        .await?;
    anyhow::ensure!(
        matches!(created.status, 200 | 201),
        "create budget: {} {}",
        created.status,
        created.text
    );
    let replay = stack
        .send(
            &owner,
            "POST",
            &budgets,
            Some(body),
            "application/json",
            &key,
        )
        .await?;
    anyhow::ensure!(
        replay.json == created.json,
        "idempotent replay differs: {} vs {}",
        replay.text,
        created.text
    );
    let foreign = stack
        .get(
            &Caller::project(other),
            &format!("/web/factory/projects/{mine}/cost-budgets"),
        )
        .await?;
    anyhow::ensure!(
        matches!(foreign.status, 404),
        "budgets of another project: {} {}",
        foreign.status,
        foreign.text
    );
    expect(
        &stack.get(&Caller::Anonymous, &budgets).await?,
        401,
        "budgets without sign-in",
    )?;

    for (index, tier) in ["mid", "smart"].iter().enumerate() {
        let extra = stack
            .send(
                &owner,
                "POST",
                &budgets,
                Some(
                    json!({"tier":tier,"unit":"calls","period":"daily","limit":"1"})
                        .to_string()
                        .into_bytes(),
                ),
                "application/json",
                &[(
                    "idempotency-key",
                    if index == 0 {
                        "e2e-budget-2"
                    } else {
                        "e2e-budget-3"
                    },
                )],
            )
            .await?;
        anyhow::ensure!(
            matches!(extra.status, 200 | 201),
            "{} {}",
            extra.status,
            extra.text
        );
    }
    publish_agent(&stack, &owner, "e2e-costly", json!({})).await?;
    stack.provider().script([
        Reply::text("the one allowed call"),
        Reply::text("must never be requested"),
    ]);
    let ask = json!({"messages":[{"role":"user","content":"spend"}]});
    let first = stack
        .post(&owner, "/api/agents/e2e-costly/generate", &ask)
        .await?;
    expect(&first, 200, "the call inside the budget")?;
    let before = stack.provider().requests().len();
    let refused = stack
        .post(&owner, "/api/agents/e2e-costly/generate", &ask)
        .await?;
    anyhow::ensure!(
        matches!(refused.status, 402 | 409 | 429),
        "a spent calls budget must stop the next call, got {} {}",
        refused.status,
        refused.text
    );
    anyhow::ensure!(
        stack.provider().requests().len() == before,
        "the model was called despite the budget"
    );
    let shown = stack.get(&owner, &budgets).await?;
    anyhow::ensure!(
        shown.json["budgets"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row["spent"] != "0" && !row["spent"].is_null())),
        "budget shows nothing spent after a paid call: {}",
        shown.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn each_agent_call_leaves_exactly_one_cost_entry() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    register_provider(&stack).await?;
    let owner = Caller::project(stack.project("ledger").await?);
    publish_agent(&stack, &owner, "e2e-ledger", json!({})).await?;
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM factory_cost_calls")
            .fetch_one(stack.pool())
            .await
    };
    let start = count().await?;
    let ask = json!({"messages":[{"role":"user","content":"count me"}]});
    for step in 1..=3 {
        stack.provider().script([Reply::text("ok")]);
        let call = stack
            .post(&owner, "/api/agents/e2e-ledger/generate", &ask)
            .await?;
        expect(&call, 200, "agent call")?;
        let total = count().await?;
        anyhow::ensure!(
            total == start + step,
            "after call {step} the ledger holds {} new entries, expected {step}",
            total - start
        );
    }
    Ok(())
}
