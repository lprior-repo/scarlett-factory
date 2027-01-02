use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Stack};

const WAIT: Duration = Duration::from_secs(45);
const ASK: &str = "version: scarlett/v1\nname: ask\nwhen:\n  manual: {}\nsteps:\n  - id: review\n    ask:\n      question: 'Which release should ship?'\n      output: selected\n  - id: result\n    finish:\n      result: selected\n";
const TWO_STEPS: &str = "version: scarlett/v1\nname: two\nwhen:\n  manual: {}\nsteps:\n  - id: first\n    run: echo one\n  - id: second\n    needs: [first]\n    run: sleep 120\n";

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn detail(call: &Call) -> &str {
    call.json["errors"][0]["detail"].as_str().unwrap_or_default()
}

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    Ok(Caller::token(&stack.token(&[project]).await?, project))
}

async fn create(stack: &Stack, caller: &Caller, source: &str) -> anyhow::Result<String> {
    let call = stack
        .post(
            caller,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"w.yaml"},
                "workflows":{"w.yaml":{"source":source,"files":{}}}}),
        )
        .await?;
    expect(&call, 201, "create run")?;
    call.json["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("created run has no id: {}", call.text))
}

async fn until<F>(what: &str, mut probe: F) -> anyhow::Result<Value>
where
    F: AsyncFnMut() -> anyhow::Result<Option<Value>>,
{
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if let Some(found) = probe().await? {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    anyhow::bail!("timed out waiting for {what}")
}

async fn kind(stack: &Stack, caller: &Caller, run: &str) -> anyhow::Result<String> {
    let call = stack.get(caller, &format!("/api/v1/runs/{run}")).await?;
    expect(&call, 200, "read run")?;
    Ok(call.json["lifecycle"]["status"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn an_ask_step_takes_one_text_answer_and_refuses_the_rest() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "ask-owner").await?;
    let other = member(&stack, "ask-other").await?;
    let run = create(&stack, &owner, ASK).await?;
    let listing = until("the pending question", async || {
        let call = stack
            .get(&owner, &format!("/api/v1/runs/{run}/questions"))
            .await?;
        Ok((call.status == 200 && call.json["meta"]["total"] == 1).then_some(call.json))
    })
    .await?;
    let question = listing["data"][0].clone();
    let qid = question["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!qid.is_empty(), "question id: {listing}");
    anyhow::ensure!(
        question["text"] == "Which release should ship?",
        "question text: {question}"
    );
    let path = format!("/api/v1/runs/{run}/questions/{qid}/answer");

    let foreign = stack
        .post(&other, &path, &json!({"kind":"text","text":"v9"}))
        .await?;
    expect(&foreign, 404, "answer from another project")?;
    anyhow::ensure!(detail(&foreign) == "Run not found.", "foreign: {}", foreign.text);

    let wrong = stack.post(&owner, &path, &json!({"kind":"yes"})).await?;
    expect(&wrong, 400, "yes answer to an ask step")?;
    anyhow::ensure!(
        detail(&wrong) == "Flow ask steps accept only nonempty text answers.",
        "wrong kind: {}",
        wrong.text
    );
    let blank = stack
        .post(&owner, &path, &json!({"kind":"text","text":"   "}))
        .await?;
    expect(&blank, 400, "blank answer")?;
    let malformed = stack.post(&owner, &path, &json!({"kind":"timeout"})).await?;
    expect(&malformed, 400, "unknown answer kind")?;
    let still = stack
        .get(&owner, &format!("/api/v1/runs/{run}/questions"))
        .await?;
    anyhow::ensure!(still.json["meta"]["total"] == 1, "refused answers keep it pending: {}", still.text);

    let answered = stack
        .post(&owner, &path, &json!({"kind":"text","text":"v2.1"}))
        .await?;
    expect(&answered, 204, "valid answer")?;
    let twice = stack
        .post(&owner, &path, &json!({"kind":"text","text":"v3"}))
        .await?;
    expect(&twice, 409, "second answer")?;
    anyhow::ensure!(
        detail(&twice) == "Question no longer exists or was already answered.",
        "second answer: {}",
        twice.text
    );
    until("the run to finish", async || {
        Ok((kind(&stack, &owner, &run).await? == "succeeded").then_some(Value::Null))
    })
    .await?;
    let drained = stack
        .get(&owner, &format!("/api/v1/runs/{run}/questions"))
        .await?;
    anyhow::ensure!(drained.json["meta"]["total"] == 0, "no question left: {}", drained.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn fork_and_rewind_from_a_finished_step_leave_the_original_and_its_costs_alone()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "lineage-owner").await?;
    let other = member(&stack, "lineage-other").await?;
    let run = create(&stack, &owner, TWO_STEPS).await?;
    let timeline_path = format!("/api/v1/runs/{run}/timeline");
    let before = until("a checkpoint in the timeline", async || {
        let call = stack.get(&owner, &timeline_path).await?;
        Ok((call.status == 200 && call.json["entries"].as_array().is_some_and(|e| !e.is_empty()))
            .then_some(call.json))
    })
    .await?;
    let entries = before["entries"].as_array().map_or(0, Vec::len);
    anyhow::ensure!(before["entries"][0]["node_name"] == "first", "first checkpoint: {before}");
    let usage_before = stack.get(&owner, "/api/v1/usage").await?;
    let run_usage_before = stack.get(&owner, &format!("/api/v1/runs/{run}/usage")).await?;
    expect(&usage_before, 200, "usage before")?;

    let bad = stack
        .post(&owner, &format!("/api/v1/runs/{run}/fork"), &json!({"target":"bogus"}))
        .await?;
    expect(&bad, 400, "fork to a target that is not a checkpoint")?;
    let foreign = stack
        .post(&other, &format!("/api/v1/runs/{run}/fork"), &json!({"target":"@1"}))
        .await?;
    expect(&foreign, 404, "fork from another project")?;

    let forked = stack
        .post(&owner, &format!("/api/v1/runs/{run}/fork"), &json!({"target":"@1"}))
        .await?;
    expect(&forked, 200, "fork")?;
    anyhow::ensure!(forked.json["source_run_id"] == run, "fork source: {}", forked.text);
    anyhow::ensure!(forked.json["target"] == "@1", "fork target: {}", forked.text);
    let fork_id = forked.json["new_run_id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!fork_id.is_empty() && fork_id != run, "fork makes a new run: {}", forked.text);

    let fresh = stack.get(&owner, &format!("/api/v1/runs/{fork_id}")).await?;
    expect(&fresh, 200, "read the fork")?;
    let fresh_timeline = stack
        .get(&owner, &format!("/api/v1/runs/{fork_id}/timeline"))
        .await?;
    expect(&fresh_timeline, 200, "fork timeline")?;
    anyhow::ensure!(
        !fresh_timeline.json["forked_from"].is_null(),
        "the fork names its origin: {}",
        fresh_timeline.text
    );
    let original = stack.get(&owner, &timeline_path).await?;
    anyhow::ensure!(
        original.json["entries"].as_array().map_or(0, Vec::len) == entries
            && original.json["forked_from"].is_null(),
        "the original's timeline changed: {}",
        original.text
    );
    anyhow::ensure!(
        kind(&stack, &owner, &run).await? == "running",
        "the original keeps running after a fork"
    );
    let run_usage_after = stack.get(&owner, &format!("/api/v1/runs/{run}/usage")).await?;
    anyhow::ensure!(
        run_usage_after.json["totals"] == run_usage_before.json["totals"],
        "original usage changed: {} vs {}",
        run_usage_before.text,
        run_usage_after.text
    );
    let fork_usage = stack.get(&owner, &format!("/api/v1/runs/{fork_id}/usage")).await?;
    expect(&fork_usage, 200, "fork usage")?;
    let usage_after = stack.get(&owner, "/api/v1/usage").await?;
    anyhow::ensure!(
        usage_after.json["totals"]["usage"] == usage_before.json["totals"]["usage"],
        "project usage counted the copied history twice: {} vs {}",
        usage_before.text,
        usage_after.text
    );

    let rewound = stack
        .post(&owner, &format!("/api/v1/runs/{run}/rewind"), &json!({"target":"@1"}))
        .await?;
    anyhow::ensure!(
        matches!(rewound.status, 200 | 207),
        "rewind: {} {}",
        rewound.status,
        rewound.text
    );
    anyhow::ensure!(rewound.json["source_run_id"] == run, "rewind source: {}", rewound.text);
    let rewound_id = rewound.json["new_run_id"].as_str().unwrap_or_default();
    anyhow::ensure!(
        !rewound_id.is_empty() && rewound_id != run && rewound_id != fork_id,
        "rewind makes its own run: {}",
        rewound.text
    );
    expect(
        &stack.get(&owner, &format!("/api/v1/runs/{rewound_id}")).await?,
        200,
        "read the rewound run",
    )?;
    Ok(())
}
