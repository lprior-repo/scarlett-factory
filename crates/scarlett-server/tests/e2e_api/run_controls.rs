use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Stack};

const WAIT: Duration = Duration::from_secs(45);
const MANIFEST: &str = "version: scarlett/v1\nname: controls\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n";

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

async fn create(stack: &Stack, caller: &Caller) -> anyhow::Result<String> {
    let call = stack
        .post(
            caller,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"controls.yaml"},
                "workflows":{"controls.yaml":{"source":MANIFEST,"files":{}}}}),
        )
        .await?;
    expect(&call, 201, "create run")?;
    call.json["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("created run has no id: {}", call.text))
}

async fn kind(stack: &Stack, caller: &Caller, run: &str) -> anyhow::Result<String> {
    let call = stack.get(caller, &format!("/api/v1/runs/{run}")).await?;
    expect(&call, 200, "read run")?;
    Ok(call.json["lifecycle"]["status"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

async fn reaches(stack: &Stack, caller: &Caller, run: &str, want: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + WAIT;
    let mut last = String::new();
    while Instant::now() < deadline {
        last = kind(stack, caller, run).await?;
        if last == want {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    anyhow::bail!("run {run} never reached {want}; last status {last:?}")
}

async fn control(
    stack: &Stack,
    caller: &Caller,
    run: &str,
    action: &str,
    body: Option<Value>,
) -> anyhow::Result<Call> {
    let path = format!("/api/v1/runs/{run}/{action}");
    match body {
        Some(body) => stack.post(caller, &path, &body).await,
        None => stack.call(caller, "POST", &path, None).await,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn pause_unpause_steer_interrupt_and_cancel_move_a_live_run() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("controls").await?;
    let caller = Caller::token(&stack.token(&[project]).await?, project);
    let run = create(&stack, &caller).await?;
    reaches(&stack, &caller, &run, "running").await?;

    let paused = control(&stack, &caller, &run, "pause", None).await?;
    expect(&paused, 200, "pause")?;
    anyhow::ensure!(paused.json["id"] == run, "pause names the run: {}", paused.text);
    anyhow::ensure!(
        paused.json["lifecycle"]["status"]["kind"] == "paused",
        "pause answers paused: {}",
        paused.text
    );
    reaches(&stack, &caller, &run, "paused").await?;

    let resumed = control(&stack, &caller, &run, "unpause", None).await?;
    expect(&resumed, 200, "unpause")?;
    reaches(&stack, &caller, &run, "running").await?;

    let blank = control(&stack, &caller, &run, "steer", Some(json!({"text":""}))).await?;
    expect(&blank, 400, "blank steer")?;
    anyhow::ensure!(
        detail(&blank) == "Steer text must not be empty.",
        "blank steer detail: {}",
        blank.text
    );
    let unknown = control(&stack, &caller, &run, "steer", Some(json!({"text":"go","bogus":1}))).await?;
    expect(&unknown, 400, "steer with an unknown field")?;
    let steered = control(&stack, &caller, &run, "steer", Some(json!({"text":"keep going"}))).await?;
    anyhow::ensure!(
        matches!(steered.status, 202),
        "steer accepted: {} {}",
        steered.status,
        steered.text
    );
    anyhow::ensure!(
        steered.json["outcome"].is_string(),
        "steer reports an outcome: {}",
        steered.text
    );
    let interrupted = control(&stack, &caller, &run, "interrupt", None).await?;
    expect(&interrupted, 202, "interrupt")?;
    anyhow::ensure!(
        interrupted.json["outcome"].is_string(),
        "interrupt reports an outcome: {}",
        interrupted.text
    );

    let timeline = stack
        .get(&caller, &format!("/api/v1/runs/{run}/timeline"))
        .await?;
    expect(&timeline, 200, "timeline")?;
    anyhow::ensure!(timeline.json["entries"].is_array(), "timeline entries: {}", timeline.text);

    let cancelled = control(&stack, &caller, &run, "cancel", None).await?;
    anyhow::ensure!(
        matches!(cancelled.status, 200 | 202),
        "cancel: {} {}",
        cancelled.status,
        cancelled.text
    );
    reaches(&stack, &caller, &run, "failed").await?;
    let again = control(&stack, &caller, &run, "cancel", None).await?;
    expect(&again, 409, "cancel of a finished run")?;
    let steer_after = control(&stack, &caller, &run, "steer", Some(json!({"text":"late"}))).await?;
    expect(&steer_after, 409, "steer of a finished run")?;

    let retried = control(&stack, &caller, &run, "retry", None).await?;
    expect(&retried, 201, "retry")?;
    let fresh = retried.json["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!fresh.is_empty() && fresh != run, "retry makes a new run: {}", retried.text);
    anyhow::ensure!(
        retried.json["retried_from"] == run,
        "retry links back: {}",
        retried.text
    );
    let original = stack.get(&caller, &format!("/api/v1/runs/{run}")).await?;
    expect(&original, 200, "read original")?;
    anyhow::ensure!(
        original.json["superseded_by"] == fresh,
        "original points at the retry: {}",
        original.text
    );
    let cleanup = control(&stack, &caller, &fresh, "cancel", None).await?;
    anyhow::ensure!(
        matches!(cleanup.status, 200 | 202),
        "cancel retry: {} {}",
        cleanup.status,
        cleanup.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn run_controls_answer_the_same_not_found_for_another_projects_run() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner_project = stack.project("controls-owner").await?;
    let other_project = stack.project("controls-other").await?;
    let owner = Caller::token(&stack.token(&[owner_project]).await?, owner_project);
    let other = Caller::token(&stack.token(&[other_project]).await?, other_project);
    let run = create(&stack, &owner).await?;
    let missing = "00000000-0000-4000-8000-000000000000";
    let mut failures = Vec::new();
    for action in ["cancel", "pause", "unpause", "approve", "start", "retry"] {
        let foreign = control(&stack, &other, &run, action, None).await?;
        let absent = control(&stack, &other, missing, action, None).await?;
        if foreign.status != 404 || detail(&foreign) != "Run not found." {
            failures.push(format!("{action} foreign: {} {}", foreign.status, foreign.text));
        }
        if absent.status != foreign.status || detail(&absent) != detail(&foreign) {
            failures.push(format!(
                "{action} foreign and missing differ: {} vs {}",
                foreign.text, absent.text
            ));
        }
    }
    let steer = control(&stack, &other, &run, "steer", Some(json!({"text":"x"}))).await?;
    if steer.status != 404 {
        failures.push(format!("steer foreign: {} {}", steer.status, steer.text));
    }
    let bad = control(&stack, &owner, "not-a-run", "cancel", None).await?;
    if bad.status != 400 || detail(&bad) != "Invalid run ID." {
        failures.push(format!("invalid id: {} {}", bad.status, bad.text));
    }
    let untouched = kind(&stack, &owner, &run).await?;
    if matches!(untouched.as_str(), "paused" | "failed") {
        failures.push(format!("a foreign caller changed the run to {untouched}"));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
