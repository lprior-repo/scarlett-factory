use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

const DB_GATE: &str =
    "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn built_in_agent_catalog_and_details_are_readable() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let project = stack.project("agent-reads").await?;
    let caller = Caller::project(project);

    let agents = stack.get(&caller, "/api/agents").await?;
    expect(&agents, 200, "agent catalog")?;
    anyhow::ensure!(
        agents.json["code-agent"]["id"] == "code-agent",
        "code-agent missing from catalog: {}",
        agents.text
    );
    anyhow::ensure!(
        agents.json["workflow-builder"]["id"] == "workflow-builder",
        "workflow-builder missing from catalog: {}",
        agents.text
    );

    let light = stack.get(&caller, "/api/agents/list/light").await?;
    expect(&light, 200, "light agent catalog")?;
    anyhow::ensure!(
        light.json["code-agent"]["id"] == "code-agent",
        "light catalog missing code-agent: {}",
        light.text
    );

    let providers = stack.get(&caller, "/api/agents/providers").await?;
    expect(&providers, 200, "agent providers")?;
    anyhow::ensure!(
        providers.json["providers"].is_array(),
        "providers is not an array: {}",
        providers.text
    );

    let detail = stack.get(&caller, "/api/agents/code-agent").await?;
    expect(&detail, 200, "code-agent detail")?;
    anyhow::ensure!(
        detail.json["id"] == "code-agent",
        "wrong agent detail: {}",
        detail.text
    );

    let missing = stack.get(&caller, "/api/agents/never-registered").await?;
    expect(&missing, 404, "unknown agent detail")?;

    let tool = stack
        .get(&caller, "/api/agents/code-agent/tools/view")
        .await?;
    expect(&tool, 200, "built-in tool detail")?;
    anyhow::ensure!(
        tool.json["id"] == "view" || tool.json["name"] == "view",
        "wrong tool detail: {}",
        tool.text
    );

    let missing_tool = stack
        .get(&caller, "/api/agents/code-agent/tools/never-a-tool")
        .await?;
    expect(&missing_tool, 404, "unknown tool detail")?;

    let anonymous = stack.get(&Caller::Anonymous, "/api/agents").await?;
    anyhow::ensure!(
        matches!(anonymous.status, 401 | 403),
        "anonymous catalog access: {} {}",
        anonymous.status,
        anonymous.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_card_exposes_the_registered_agent_and_rejects_unknown_ids() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let project = stack.project("agent-card").await?;
    let caller = Caller::project(project);

    let card = stack
        .get(&caller, "/api/.well-known/code-agent/agent-card.json")
        .await?;
    expect(&card, 200, "agent card")?;
    anyhow::ensure!(
        card.json["name"] == "code-agent",
        "wrong card name: {}",
        card.text
    );
    anyhow::ensure!(
        card.json["skills"].is_array(),
        "card skills missing: {}",
        card.text
    );

    let missing = stack
        .get(&caller, "/api/.well-known/never-registered/agent-card.json")
        .await?;
    expect(&missing, 404, "unknown agent card")?;

    let bad_version = stack
        .send(
            &caller,
            "GET",
            "/api/.well-known/code-agent/agent-card.json",
            None,
            "application/json",
            &[("a2a-version", "9.9")],
        )
        .await?;
    expect(&bad_version, 400, "unsupported agent card version")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_plan_and_skill_reads_validate_inputs() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let project = stack.project("agent-read-inputs").await?;
    let caller = Caller::project(project);

    let no_path = stack
        .get(&caller, "/api/agents/code-agent/plans/file")
        .await?;
    expect(&no_path, 400, "plan read without path")?;

    let traversal = stack
        .get(
            &caller,
            "/api/agents/code-agent/plans/file?path=../secret.md",
        )
        .await?;
    anyhow::ensure!(
        matches!(traversal.status, 400 | 404),
        "plan traversal accepted: {} {}",
        traversal.status,
        traversal.text
    );

    let missing_skill = stack
        .get(&caller, "/api/agents/code-agent/skills/never-a-skill")
        .await?;
    expect(&missing_skill, 404, "unknown agent skill")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn voice_and_browser_reads_report_unconfigured_capabilities() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let project = stack.project("agent-capabilities").await?;
    let caller = Caller::project(project);

    let speakers = stack
        .get(&caller, "/api/agents/code-agent/voice/speakers")
        .await?;
    expect(&speakers, 200, "voice speakers")?;
    anyhow::ensure!(
        speakers.json.is_array(),
        "speakers is not an array: {}",
        speakers.text
    );

    let deprecated = stack.get(&caller, "/api/agents/code-agent/speakers").await?;
    expect(&deprecated, 501, "deprecated speakers route")?;
    anyhow::ensure!(
        deprecated.json
            == json!({
                "error":"Not implemented",
                "operation":"GET_SPEAKERS_DEPRECATED_ROUTE",
                "slice":"MA22"
            }),
        "unexpected deprecated speakers body: {}",
        deprecated.text
    );

    let listener = stack
        .get(&caller, "/api/agents/code-agent/voice/listener")
        .await?;
    expect(&listener, 200, "voice listener")?;
    anyhow::ensure!(
        listener.json["enabled"].is_boolean(),
        "listener enabled missing: {}",
        listener.text
    );

    let session = stack
        .get(&caller, "/api/agents/code-agent/browser/session")
        .await?;
    expect(&session, 200, "browser session")?;
    anyhow::ensure!(
        session.json["hasSession"] == false,
        "unexpected active browser session: {}",
        session.text
    );
    anyhow::ensure!(
        session.json["screencastAvailable"].is_boolean(),
        "screencast availability missing: {}",
        session.text
    );

    let stream = stack.get(&caller, "/browser/code-agent/stream").await?;
    expect(&stream, 404, "browser stream without a session")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_objective_round_trip_uses_the_persisted_thread() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let local = Caller::local();
    let created = stack
        .post(
            &local,
            "/api/agent-controller/code/sessions",
            &json!({"sessionId":"agent-objective-session","resourceId":"local","threadId":"agent-objective-thread"}),
        )
        .await?;
    expect(&created, 200, "create objective session")?;

    let empty = stack
        .get(
            &local,
            "/api/agents/code-agent/threads/agent-objective-thread/objective",
        )
        .await?;
    expect(&empty, 200, "empty agent objective")?;
    anyhow::ensure!(empty.json == json!({}), "unexpected initial goal: {}", empty.text);

    let set = stack
        .put(
            &local,
            "/api/agents/code-agent/threads/agent-objective-thread/objective",
            &json!({"objective":"Ship the agent surface","maxRuns":4}),
        )
        .await?;
    expect(&set, 200, "set agent objective")?;
    anyhow::ensure!(
        set.json["goal"]["objective"] == "Ship the agent surface"
            && set.json["goal"]["maxRuns"] == 4,
        "objective was not saved: {}",
        set.text
    );

    let read = stack
        .get(
            &local,
            "/api/agents/code-agent/threads/agent-objective-thread/objective",
        )
        .await?;
    expect(&read, 200, "read saved agent objective")?;
    anyhow::ensure!(
        read.json["goal"]["objective"] == "Ship the agent surface"
            && read.json["goal"]["maxRuns"] == 4,
        "objective readback differs: {}",
        read.text
    );

    let foreign = stack
        .get(
            &local,
            "/api/agents/code-agent/threads/agent-objective-thread/objective?resourceId=other-resource",
        )
        .await?;
    expect(&foreign, 403, "objective from another resource")?;

    let missing = stack
        .get(&local, "/api/agents/code-agent/threads/missing-thread/objective")
        .await?;
    expect(&missing, 404, "objective for missing thread")?;

    let cleared = stack
        .delete(
            &local,
            "/api/agents/code-agent/threads/agent-objective-thread/objective",
        )
        .await?;
    expect(&cleared, 200, "clear agent objective")?;
    let after = stack
        .get(
            &local,
            "/api/agents/code-agent/threads/agent-objective-thread/objective",
        )
        .await?;
    expect(&after, 200, "objective after clear")?;
    anyhow::ensure!(after.json == json!({}), "goal survived clear: {}", after.text);
    Ok(())
}
