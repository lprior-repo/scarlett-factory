use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Reply, Stack};

const PROVIDER: &str = "scripted";
const WAIT: Duration = Duration::from_secs(45);
const SETTLE: Duration = Duration::from_secs(8);
const YEAR_MS: i64 = 365 * 24 * 60 * 60 * 1000;

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn now_ms() -> anyhow::Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64)
}

async fn trigger_counts(stack: &Stack, schedule: &str) -> anyhow::Result<(i64, i64, i64)> {
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), \
         count(*) FILTER (WHERE outcome='native-agent-pending'), \
         count(*) FILTER (WHERE outcome='succeeded') \
         FROM public.scarlett_schedule_triggers WHERE schedule_id=$1",
    )
    .bind(schedule)
    .fetch_one(stack.pool())
    .await?;
    Ok(row)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn queued_fire_survives_a_crash_before_its_run_starts_and_fires_exactly_once()
-> anyhow::Result<()> {
    let mut stack = Stack::start().await?;
    let registered = stack
        .post(
            &Caller::local(),
            "/web/config/custom-providers",
            &json!({"name":PROVIDER,"url":stack.provider().base(),"apiKey":"scripted-key","models":["scripted"]}),
        )
        .await?;
    anyhow::ensure!(
        matches!(registered.status, 200 | 201),
        "provider registration: {} {}",
        registered.status,
        registered.text
    );
    let project = stack.project("fire-crash").await?;
    let owner = Caller::project(project);
    let agent = stack
        .post(
            &owner,
            "/api/stored/agents",
            &json!({"id":"crash-agent","name":"crash-agent","instructions":"Answer briefly.","model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true}),
        )
        .await?;
    expect(&agent, 200, "create agent")?;
    let created = stack
        .post(
            &owner,
            "/api/schedules",
            &json!({"id":"crash-fire","agentId":"crash-agent","prompt":"report","cron":"0 0 1 1 *","timezone":"UTC"}),
        )
        .await?;
    expect(&created, 200, "create schedule")?;
    let id = created.json["id"].as_str().unwrap_or_default().to_owned();
    let item = format!("/api/schedules/{id}");
    let triggers_path = format!("{item}/triggers");
    let before = stack.get(&owner, &item).await?;
    expect(&before, 200, "read schedule before crash")?;
    let next_before_crash = before.json["nextFireAt"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("nextFireAt missing: {}", before.text))?;

    let target: sqlx::types::Json<Value> =
        sqlx::query_scalar("SELECT target FROM public.scarlett_schedules WHERE id=$1")
            .bind(&id)
            .fetch_one(stack.pool())
            .await?;
    let due = now_ms()? - 5_000;
    let claim = "sched_crash_fire_1";
    let advanced = next_before_crash.max(due + YEAR_MS);

    stack.stop();
    let mut tx = stack.pool().begin().await?;
    sqlx::query(
        "INSERT INTO public.scarlett_schedule_triggers \
         (id, schedule_id, scheduled_fire_at, actual_fire_at, outcome, trigger_kind, metadata) \
         VALUES ($1,$2,$3,$4,'native-agent-pending','schedule-fire',$5)",
    )
    .bind(claim)
    .bind(&id)
    .bind(due)
    .bind(due + 1_000)
    .bind(&target)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE public.scarlett_schedules SET next_fire_at=$1, last_fire_at=$2, updated_at=$3 WHERE id=$4",
    )
    .bind(advanced)
    .bind(due)
    .bind(due + 1_000)
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    anyhow::ensure!(
        trigger_counts(&stack, &id).await? == (1, 1, 0),
        "queued fire row was not durable before restart"
    );

    stack.provider().script([Reply::text("crash-recovered answer")]);
    stack.restart().await?;

    let deadline = Instant::now() + WAIT;
    let after_first = loop {
        let call = stack.get(&owner, &triggers_path).await?;
        let done = call.json["triggers"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["outcome"] == "succeeded").cloned());
        if let Some(row) = done {
            break (call, row);
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "queued fire never reached a run after restart: {}",
            call.text
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let (listed, run) = after_first;
    anyhow::ensure!(
        listed.json["triggers"].as_array().map_or(0, Vec::len) == 1,
        "expected exactly one trigger after restart: {}",
        listed.text
    );
    anyhow::ensure!(
        run["runId"] == claim,
        "the run is not the queued claim: {run}"
    );
    anyhow::ensure!(
        run["scheduledFireAt"] == due,
        "the run lost its scheduled slot: {run}"
    );
    let calls_after_first = stack.provider().requests().len();
    anyhow::ensure!(
        calls_after_first == 1,
        "expected exactly one model call for the fire, got {calls_after_first}"
    );
    let advanced_read = stack.get(&owner, &item).await?;
    expect(&advanced_read, 200, "read schedule after recovery")?;
    let next_after_first = advanced_read.json["nextFireAt"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("nextFireAt missing: {}", advanced_read.text))?;
    anyhow::ensure!(
        next_after_first > due && next_after_first == advanced,
        "nextFireAt {next_after_first} did not stay advanced past {due} (expected {advanced})"
    );

    stack.restart().await?;
    tokio::time::sleep(SETTLE).await;
    let settled = stack.get(&owner, &triggers_path).await?;
    let count = settled.json["triggers"].as_array().map_or(0, Vec::len);
    anyhow::ensure!(
        count == 1,
        "second restart created triggers: {count} {}",
        settled.text
    );
    anyhow::ensure!(
        trigger_counts(&stack, &id).await? == (1, 0, 1),
        "second restart changed the fire rows"
    );
    anyhow::ensure!(
        stack.provider().requests().len() == 1,
        "second restart made another model call: {}",
        stack.provider().requests().len()
    );
    let settled_read = stack.get(&owner, &item).await?;
    anyhow::ensure!(
        settled_read.json["nextFireAt"] == next_after_first,
        "second restart moved nextFireAt: {}",
        settled_read.text
    );
    Ok(())
}
