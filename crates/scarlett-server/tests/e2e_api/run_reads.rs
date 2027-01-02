use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Stack};

const MANIFEST: &str = "version: scarlett/v1\nname: reads\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n";
const MISSING: &str = "00000000000000000000000000";

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    Ok(Caller::token(&stack.token(&[project]).await?, project))
}

async fn create(stack: &Stack, caller: &Caller) -> anyhow::Result<String> {
    let call = stack
        .post(
            caller,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"reads.yaml"},
                "workflows":{"reads.yaml":{"source":MANIFEST,"files":{}}}}),
        )
        .await?;
    expect(&call, 201, "create run")?;
    call.json["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("created run has no id: {}", call.text))
}

fn detail(call: &Call) -> &str {
    call.json["errors"][0]["detail"].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn state_events_and_usage_describe_the_created_run_and_hide_it_from_others()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "reads-owner").await?;
    let other = member(&stack, "reads-other").await?;
    let run = create(&stack, &owner).await?;
    let mut failures = Vec::new();

    let state = stack.get(&owner, &format!("/api/v1/runs/{run}/state")).await?;
    if state.status != 200 || state.json["spec"]["run_id"] != run {
        failures.push(format!("state: {} {}", state.status, state.text));
    }

    let events = stack.get(&owner, &format!("/api/v1/runs/{run}/events")).await?;
    if events.status != 200
        || !events.json["data"].is_array()
        || events.json["meta"]["has_more"].as_bool().is_none()
    {
        failures.push(format!("events: {} {}", events.status, events.text));
    }
    let first = events.json["data"].as_array().map_or(0, Vec::len);
    if first == 0 {
        failures.push(format!("a created run has no events: {}", events.text));
    }
    let limited = stack
        .get(&owner, &format!("/api/v1/runs/{run}/events?limit=1"))
        .await?;
    if limited.status != 200 || limited.json["data"].as_array().map(Vec::len) != Some(1) {
        failures.push(format!("events limit=1: {} {}", limited.status, limited.text));
    }
    if first > 1 && limited.json["meta"]["has_more"] != true {
        failures.push(format!("events limit=1 has_more: {}", limited.text));
    }
    for (query, message) in [
        ("limit=0", "limit must be greater than 0"),
        ("limit=abc", "limit must be an integer"),
        ("after=-1", "after must be a non-negative integer"),
    ] {
        let bad = stack
            .get(&owner, &format!("/api/v1/runs/{run}/events?{query}"))
            .await?;
        if bad.status != 400 || detail(&bad) != message {
            failures.push(format!("events {query}: {} {}", bad.status, bad.text));
        }
    }

    let usage = stack.get(&owner, &format!("/api/v1/runs/{run}/usage")).await?;
    if usage.status != 200
        || !usage.json["stages"].is_array()
        || !usage.json["totals"]["usage"]["tokens"].is_object()
    {
        failures.push(format!("run usage: {} {}", usage.status, usage.text));
    }
    let totals = stack.get(&owner, "/api/v1/usage").await?;
    if totals.status != 200 || !totals.json["totals"]["usage"]["tokens"].is_object() {
        failures.push(format!("usage: {} {}", totals.status, totals.text));
    }

    for suffix in ["state", "events", "usage", "stages", "logs"] {
        let foreign = stack
            .get(&other, &format!("/api/v1/runs/{run}/{suffix}"))
            .await?;
        let absent = stack
            .get(&other, &format!("/api/v1/runs/{MISSING}/{suffix}"))
            .await?;
        if foreign.status != 404 || absent.status != 404 || detail(&foreign) != detail(&absent) {
            failures.push(format!(
                "{suffix}: foreign {} {} vs missing {} {}",
                foreign.status, foreign.text, absent.status, absent.text
            ));
        }
    }
    let bad = stack.get(&owner, "/api/v1/runs/not-a-run/usage").await?;
    if bad.status != 400 {
        failures.push(format!("usage bad id: {} {}", bad.status, bad.text));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn saved_insight_queries_run_record_history_and_stay_in_their_project() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = member(&stack, "insights-owner").await?;
    let other = member(&stack, "insights-other").await?;
    let mut failures = Vec::new();

    let created = stack
        .post(
            &owner,
            "/api/v1/insights/queries",
            &json!({"name":"one","sql":"SELECT 1 AS one"}),
        )
        .await?;
    expect(&created, 201, "save query")?;
    let id = created.json["id"].as_str().unwrap_or_default().to_owned();
    if id.is_empty() || created.json["sql"] != "SELECT 1 AS one" || created.json["name"] != "one" {
        failures.push(format!("saved query: {}", created.text));
    }
    let listed = stack.get(&owner, "/api/v1/insights/queries").await?;
    let ids: Vec<&Value> = listed.json["data"]
        .as_array()
        .map(|rows| rows.iter().map(|row| &row["id"]).collect())
        .unwrap_or_default();
    if listed.status != 200 || !ids.contains(&&json!(id)) {
        failures.push(format!("list queries: {} {}", listed.status, listed.text));
    }
    let read = stack
        .get(&owner, &format!("/api/v1/insights/queries/{id}"))
        .await?;
    if read.status != 200 || read.json["name"] != "one" {
        failures.push(format!("read query: {} {}", read.status, read.text));
    }
    let renamed = stack
        .put(
            &owner,
            &format!("/api/v1/insights/queries/{id}"),
            &json!({"name":"two","sql":"SELECT 2 AS two"}),
        )
        .await?;
    if renamed.status != 200 || renamed.json["name"] != "two" || renamed.json["sql"] != "SELECT 2 AS two"
    {
        failures.push(format!("update query: {} {}", renamed.status, renamed.text));
    }

    let foreign_read = stack
        .get(&other, &format!("/api/v1/insights/queries/{id}"))
        .await?;
    let absent_read = stack
        .get(&other, "/api/v1/insights/queries/00000000000000000000000000")
        .await?;
    if foreign_read.status != 404 || absent_read.status != 404 {
        failures.push(format!(
            "foreign query read: {} vs missing {}",
            foreign_read.status, absent_read.status
        ));
    }
    let foreign_delete = stack
        .delete(&other, &format!("/api/v1/insights/queries/{id}"))
        .await?;
    if foreign_delete.status != 404 {
        failures.push(format!("foreign delete: {} {}", foreign_delete.status, foreign_delete.text));
    }
    let foreign_list = stack.get(&other, "/api/v1/insights/queries").await?;
    if foreign_list.json["data"].as_array().is_none_or(|rows| !rows.is_empty()) {
        failures.push(format!("foreign list leaks: {}", foreign_list.text));
    }

    let ran = stack
        .post(&owner, "/api/v1/insights/execute", &json!({"sql":"SELECT 1 AS one"}))
        .await?;
    if ran.status != 200
        || ran.json["columns"] != json!(["one"])
        || ran.json["rows"] != json!([[1]])
        || ran.json["row_count"] != 1
    {
        failures.push(format!("execute: {} {}", ran.status, ran.text));
    }
    let empty = stack
        .post(&owner, "/api/v1/insights/execute", &json!({"sql":"   "}))
        .await?;
    if empty.status != 400 {
        failures.push(format!("empty sql: {} {}", empty.status, empty.text));
    }
    let history = stack.get(&owner, "/api/v1/insights/history").await?;
    let recorded = history.json["data"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["sql"] == "SELECT 1 AS one"));
    if history.status != 200 || !recorded {
        failures.push(format!("history: {} {}", history.status, history.text));
    }
    let foreign_history = stack.get(&other, "/api/v1/insights/history").await?;
    if foreign_history
        .json["data"]
        .as_array()
        .is_none_or(|rows| !rows.is_empty())
    {
        failures.push(format!("foreign history leaks: {}", foreign_history.text));
    }

    let deleted = stack
        .delete(&owner, &format!("/api/v1/insights/queries/{id}"))
        .await?;
    if deleted.status != 204 {
        failures.push(format!("delete: {} {}", deleted.status, deleted.text));
    }
    let gone = stack
        .get(&owner, &format!("/api/v1/insights/queries/{id}"))
        .await?;
    if gone.status != 404 {
        failures.push(format!("read after delete: {} {}", gone.status, gone.text));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
