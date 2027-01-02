use serde_json::{json, Value};

use crate::e2e_support::Reply;
use crate::kit::{until, World};

const SOURCE: &str = "version: scarlett/v1\nname: e2e-content\nwhen:\n  manual: {}\nsteps:\n  - id: seed\n    set:\n      output: answer\n      value: \"1\"\n  - id: ask\n    needs: [seed]\n    step: model\n    config:\n      model: auto\n      prompt: 'Reply with only the number.'\n      input: \"${{ to_string(nodes.seed.output) }}\"\n  - id: write\n    needs: [ask]\n    run: echo E2E-LOG-LINE-27 && echo changed-by-run > e2e-changed.txt\n  - id: done\n    needs: [write]\n    finish:\n      result: answer\n";
const LOG_LINE: &str = "E2E-LOG-LINE-27";

async fn get(world: &World, path: &str) -> anyhow::Result<Value> {
    let (status, body) = world.api("GET", Some(world.project), path, None).await?;
    anyhow::ensure!(status == 200, "{path} answered {status}: {body}");
    Ok(body)
}

fn items(body: &Value) -> anyhow::Result<Vec<Value>> {
    body["data"]
        .as_array()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("page without data: {body}"))
}

fn duration(ms: i64) -> String {
    if ms < 1_000 {
        format!("{}ms", ms.max(0))
    } else if ms < 60_000 {
        if ms % 1_000 == 0 {
            format!("{}s", ms / 1_000)
        } else {
            format!("{:.1}s", ms as f64 / 1_000.0)
        }
    } else if ms < 3_600_000 {
        let seconds = (ms % 60_000 + 500) / 1_000;
        if seconds > 0 {
            format!("{}m {seconds}s", ms / 60_000)
        } else {
            format!("{}m", ms / 60_000)
        }
    } else if ms < 86_400_000 {
        let minutes = (ms % 3_600_000 + 30_000) / 60_000;
        if minutes > 0 {
            format!("{}h {minutes}m", ms / 3_600_000)
        } else {
            format!("{}h", ms / 3_600_000)
        }
    } else {
        let hours = (ms % 86_400_000 + 1_800_000) / 3_600_000;
        if hours > 0 {
            format!("{}d {hours}h", ms / 86_400_000)
        } else {
            format!("{}d", ms / 86_400_000)
        }
    }
}

async fn state_created_ms(world: &World, run: &str) -> anyhow::Result<i64> {
    let state = get(world, &format!("/api/v1/runs/{run}")).await?;
    let created = state["timestamps"]["created_at"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("run without timestamps.created_at: {state}"))?;
    Ok(chrono::DateTime::parse_from_rfc3339(created)?.timestamp_millis())
}

async fn show(world: &World, path: &str, expected: &[String]) -> anyhow::Result<()> {
    world.goto(path).await?;
    world.settled().await?;
    for text in expected {
        world.wait_text(text).await?;
    }
    Ok(())
}

pub async fn run_screens_show_the_runs_own_content(world: &World) -> anyhow::Result<()> {
    world.provider.script([Reply::text("1")]);
    let body = json!({
        "version": 1, "cwd": "/work", "target": {"path": "e2e.yaml"},
        "workflows": {"e2e.yaml": {"source": SOURCE, "files": {}}}
    });
    let (status, reply) = world
        .api("POST", Some(world.project), "/api/v1/runs", Some(&body))
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "create answered {status}: {reply}"
    );
    let run = reply["id"]
        .as_str()
        .or_else(|| reply["run_id"].as_str())
        .ok_or_else(|| anyhow::anyhow!("no run id: {reply}"))?
        .to_owned();
    let project = world.project;
    until("the run to finish", || async {
        let state = get(world, &format!("/api/v1/runs/{run}")).await?;
        let text = state["lifecycle"]["status"]["kind"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("run without lifecycle.status.kind: {state}"))?
            .to_owned();
        anyhow::ensure!(
            !matches!(text.as_str(), "failed" | "canceled" | "cancelled"),
            "the run ended as {text}: {state}"
        );
        Ok((text == "succeeded").then_some(()))
    })
    .await?;

    let run_api = format!("/factories/{project}/flow/runs/{run}");
    let base = format!("/factories/{project}/runs/{run}");

    let stages = items(&get(world, &format!("/api/v1/runs/{run}/stages")).await?)?;
    anyhow::ensure!(!stages.is_empty(), "the run has no stages");
    let mut expected = Vec::new();
    for stage in &stages {
        let name = stage["name"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("stage without a name: {stage}"))?;
        let status = stage["status"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("stage without a status: {stage}"))?;
        anyhow::ensure!(status == "succeeded", "stage {name} ended as {status}");
        expected.push(name.to_owned());
    }
    show(world, &format!("{run_api}/stages"), &expected).await?;
    let text = world.body_text().await?.to_lowercase();
    anyhow::ensure!(
        text.contains("succeeded"),
        "stages must show their final status"
    );

    let usage = get(world, &format!("/api/v1/runs/{run}/usage")).await?;
    let totals = &usage["totals"]["usage"];
    anyhow::ensure!(
        totals["tokens"]["input"] == 11 && totals["tokens"]["output"] == 7,
        "the provider reported 11 in and 7 out, the run recorded {totals}"
    );
    let cost = totals["cost"]["usd_micros"].as_u64().map_or_else(
        || "unknown".to_owned(),
        |micros| format!("${:.6}", micros as f64 / 1_000_000.0),
    );
    show(
        world,
        &format!("{run_api}/usage"),
        &["11 / 7".to_owned(), cost],
    )
    .await?;

    let events = items(
        &get(
            world,
            &format!("/api/v1/runs/{run}/events?limit=1000&after=0"),
        )
        .await?,
    )?;
    let first = events
        .first()
        .ok_or_else(|| anyhow::anyhow!("the run has no events"))?;
    let kind = first["kind"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("event without a kind: {first}"))?;
    let name = if kind == "workflow" {
        first["item"]["record"]["body"]["event"].as_str()
    } else {
        first["item"]["record"]["kind"].as_str()
    }
    .unwrap_or(kind)
    .to_owned();
    let recorded = first["recorded_at"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("event without recorded_at: {first}"))?;
    let created = state_created_ms(world, &run).await?;
    show(
        world,
        &format!("{base}/events"),
        &[name, duration(recorded - created)],
    )
    .await?;

    show(world, &format!("{base}/logs"), &[LOG_LINE.to_owned()]).await?;
    show(
        world,
        &format!("{base}/files"),
        &["e2e-changed.txt".to_owned(), "+changed-by-run".to_owned()],
    )
    .await?;

    let preview = format!("/factories/{project}/flow/preview/runs/{run}");
    for tab in ["graph", "steps", "changes", "timeline"] {
        world.goto(&format!("{preview}/{tab}")).await?;
        world.settled().await?;
        world.wait_no_text("Could not load run").await?;
    }
    show(world, &format!("{preview}/steps"), &expected).await?;
    show(
        world,
        &format!("{preview}/changes"),
        &["e2e-changed.txt".to_owned()],
    )
    .await?;
    show(
        world,
        &format!("{preview}/timeline"),
        &["Timeline".to_owned()],
    )
    .await?;
    world.goto(&format!("{preview}/pair")).await?;
    world.settled().await?;
    world.wait_text("Pair").await?;
    Ok(())
}
