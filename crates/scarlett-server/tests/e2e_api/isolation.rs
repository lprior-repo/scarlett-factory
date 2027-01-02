use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Reply, Stack};

const PROVIDER: &str = "scripted";

struct Family {
    name: &'static str,
    create: &'static str,
    body: Value,
    id_key: &'static str,
    item: &'static str,
    list: &'static str,
    update: Option<(&'static str, Value)>,
    reads: &'static [&'static str],
    deletable: bool,
}

fn families() -> Vec<Family> {
    vec![
        Family {
            name: "stored agents",
            create: "/api/stored/agents",
            body: json!({"id":"iso-agent","name":"iso-agent","instructions":"Answer briefly.","model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true}),
            id_key: "id",
            item: "/api/stored/agents/{id}",
            list: "/api/stored/agents",
            update: Some(("PATCH", json!({"name":"renamed by B"}))),
            reads: &["/versions", "/dependents"],
            deletable: true,
        },
        Family {
            name: "stored workflows",
            create: "/api/stored/workflows",
            body: json!({
                "id":"iso-workflow",
                "inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},
                "outputSchema":{"type":"object","properties":{"greeting":{"type":"string"}},"required":["greeting"]},
                "graph":[{"type":"mapping","id":"format","mapConfig":json!({"greeting":{"template":"Hello, ${initData.name}!"}}).to_string()}]
            }),
            id_key: "id",
            item: "/api/stored/workflows/{id}",
            list: "/api/stored/workflows",
            update: None,
            reads: &[],
            deletable: true,
        },
        Family {
            name: "stored skills",
            create: "/api/stored/skills",
            body: json!({"id":"iso-skill","name":"iso-skill","description":"d","instructions":"Do it."}),
            id_key: "id",
            item: "/api/stored/skills/{id}",
            list: "/api/stored/skills",
            update: Some(("PATCH", json!({"description":"changed by B"}))),
            reads: &[],
            deletable: true,
        },
        Family {
            name: "stored workspaces",
            create: "/api/stored/workspaces",
            body: json!({"id":"iso-workspace","name":"iso-workspace"}),
            id_key: "id",
            item: "/api/stored/workspaces/{id}",
            list: "/api/stored/workspaces",
            update: Some(("PATCH", json!({"name":"changed by B"}))),
            reads: &[],
            deletable: true,
        },
        Family {
            name: "datasets",
            create: "/api/datasets",
            body: json!({"name":"iso-dataset","description":"d"}),
            id_key: "id",
            item: "/api/datasets/{id}",
            list: "/api/datasets",
            update: Some(("PATCH", json!({"name":"changed by B"}))),
            reads: &["/items", "/versions", "/experiments"],
            deletable: true,
        },
        Family {
            name: "memory threads",
            create: "/api/memory/threads",
            body: json!({"resourceId":"iso-resource","title":"iso-thread","threadId":"iso-thread"}),
            id_key: "id",
            item: "/api/memory/threads/{id}",
            list: "/api/memory/threads?resourceId=iso-resource",
            update: Some(("PATCH", json!({"title":"changed by B"}))),
            reads: &["/messages", "/working-memory"],
            deletable: true,
        },
    ]
}

fn masked(call: &Call, id: &str) -> (u16, String) {
    (call.status, call.text.replace(id, "<id>"))
}

async fn call(
    stack: &Stack,
    caller: &Caller,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> anyhow::Result<Call> {
    stack.call(caller, method, path, body).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn another_project_sees_a_foreign_id_exactly_as_a_missing_one() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = Caller::project(stack.project("iso-a").await?);
    let b = Caller::project(stack.project("iso-b").await?);
    let mut failures = Vec::new();
    for family in families() {
        let created = call(&stack, &a, "POST", family.create, Some(&family.body)).await?;
        if created.status != 200 && created.status != 201 {
            failures.push(format!(
                "{}: create answered {} {}",
                family.name, created.status, created.text
            ));
            continue;
        }
        let Some(id) = created.json[family.id_key].as_str().map(str::to_owned) else {
            failures.push(format!("{}: no id in {}", family.name, created.text));
            continue;
        };
        let missing = "no-such-row-anywhere";
        let mut probes: Vec<(String, String, Option<Value>)> = Vec::new();
        probes.push(("GET".into(), family.item.into(), None));
        for suffix in family.reads {
            probes.push(("GET".into(), format!("{}{suffix}", family.item), None));
        }
        if let Some((method, body)) = &family.update {
            probes.push((method.to_string(), family.item.into(), Some(body.clone())));
        }
        if family.deletable {
            probes.push(("DELETE".into(), family.item.into(), None));
        }
        let before = call(&stack, &a, "GET", &family.item.replace("{id}", &id), None).await?;
        for (method, template, body) in probes {
            let foreign = call(
                &stack,
                &b,
                &method,
                &template.replace("{id}", &id),
                body.as_ref(),
            )
            .await?;
            let absent = call(
                &stack,
                &b,
                &method,
                &template.replace("{id}", missing),
                body.as_ref(),
            )
            .await?;
            let (foreign_view, absent_view) = (masked(&foreign, &id), masked(&absent, missing));
            let absent_view = (absent_view.0, absent_view.1.replace(missing, "<id>"));
            if foreign_view != absent_view {
                failures.push(format!(
                    "{}: B {method} {template} with A's id answered {} {:?}, a missing id answered {} {:?}",
                    family.name, foreign_view.0, foreign_view.1, absent_view.0, absent_view.1
                ));
            }
        }
        let listed = call(&stack, &b, "GET", family.list, None).await?;
        if listed.text.contains(&id) {
            failures.push(format!("{}: B's list shows A's id", family.name));
        }
        let after = call(&stack, &a, "GET", &family.item.replace("{id}", &id), None).await?;
        if after.status != before.status || after.json != before.json {
            failures.push(format!(
                "{}: A's row changed after B's attempts: {} -> {} {}",
                family.name, before.text, after.status, after.text
            ));
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

async fn register_provider(stack: &Stack, caller: &Caller) -> anyhow::Result<()> {
    let call = stack
        .post(
            caller,
            "/web/config/custom-providers",
            &json!({"name":PROVIDER,"url":stack.provider().base(),"apiKey":"scripted-key","models":["scripted"]}),
        )
        .await?;
    anyhow::ensure!(
        call.status == 200,
        "provider: {} {}",
        call.status,
        call.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn workflow_runs_of_one_project_are_invisible_and_untouchable_from_another()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = Caller::project(stack.project("run-a").await?);
    let b = Caller::project(stack.project("run-b").await?);
    let workflow = families().remove(1).body;
    let saved = stack.post(&a, "/api/stored/workflows", &workflow).await?;
    anyhow::ensure!(saved.status == 200, "{}", saved.text);
    let runs = "/api/workflows/iso-workflow/runs";
    let created = stack
        .post(
            &a,
            "/api/workflows/iso-workflow/create-run?runId=iso-run",
            &json!({}),
        )
        .await?;
    anyhow::ensure!(created.status == 200, "{}", created.text);
    let mut failures = Vec::new();
    let run = format!("{runs}/iso-run");
    let listed = stack.get(&b, runs).await?;
    if listed.text.contains("iso-run") {
        failures.push(format!("B lists A's run: {}", listed.text));
    }
    let own = stack.get(&a, &run).await?;
    for (method, path, body) in [
        ("GET", run.clone(), None),
        ("POST", format!("{run}/cancel"), Some(json!({}))),
        ("DELETE", run.clone(), None),
    ] {
        let foreign = call(&stack, &b, method, &path, body.as_ref()).await?;
        let absent = call(
            &stack,
            &b,
            method,
            &path.replace("iso-run", "no-such-run"),
            body.as_ref(),
        )
        .await?;
        if foreign.status != absent.status || foreign.status != 404 {
            failures.push(format!(
                "B {method} {path}: {} vs missing {}",
                foreign.status, absent.status
            ));
        }
    }
    let bulk = stack
        .post(
            &b,
            "/api/workflows/iso-workflow/restart-all-active-workflow-runs",
            &json!({}),
        )
        .await?;
    if bulk.status == 200 && bulk.text.contains("iso-run") {
        failures.push(format!("B's bulk restart reached A's run: {}", bulk.text));
    }
    let again = stack.get(&a, &run).await?;
    if again.status != own.status || again.json["status"] != own.json["status"] {
        failures.push(format!("A's run changed: {} -> {}", own.text, again.text));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn traces_threads_and_suspended_runs_do_not_cross_projects() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = Caller::project(stack.project("trace-a").await?);
    let b = Caller::project(stack.project("trace-b").await?);
    register_provider(&stack, &a).await?;
    let agent = families().remove(0).body;
    let saved = stack.post(&a, "/api/stored/agents", &agent).await?;
    anyhow::ensure!(saved.status == 200, "{}", saved.text);
    stack
        .provider()
        .script([Reply::text("first"), Reply::text("summary of a")]);
    let memory = json!({"thread":"iso-conversation","resource":"iso-user"});
    let first = stack
        .post(
            &a,
            "/api/agents/iso-agent/generate",
            &json!({"messages":"remember the number 7","memory":memory}),
        )
        .await?;
    anyhow::ensure!(first.status == 200, "{}", first.text);
    let mut failures = Vec::new();
    let traces = stack.get(&b, "/api/observability/traces").await?;
    if traces.status == 200
        && traces.json["spans"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    {
        failures.push(format!("B lists A's traces: {}", traces.text));
    }
    let stolen = stack
        .post(
            &b,
            "/api/agents/iso-agent/generate",
            &json!({"messages":"what was the number?","memory":memory}),
        )
        .await?;
    if stolen.status == 200 {
        failures.push(format!("B generated inside A's thread: {}", stolen.text));
    }
    let thread = stack
        .get(&a, "/api/memory/threads/iso-conversation")
        .await?;
    let messages = stack
        .get(&a, "/api/memory/threads/iso-conversation/messages")
        .await?;
    if messages.text.contains("what was the number") {
        failures.push(format!(
            "B's message landed in A's thread: {} {}",
            thread.text, messages.text
        ));
    }
    let suspended = stack
        .get(&b, "/api/agents/iso-agent/suspended-runs")
        .await?;
    if suspended.status == 200
        && suspended
            .json
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    {
        failures.push(format!("B sees A's suspended runs: {}", suspended.text));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn a_token_limited_to_one_project_cannot_reach_another_through_the_path() -> anyhow::Result<()>
{
    let stack = Stack::start().await?;
    let a = stack.project("flow-a").await?;
    let b = stack.project("flow-b").await?;
    let token = stack.token(&[b]).await?;
    let limited = Caller::token(&token, b);
    let foreign = stack.get(&limited, &format!("/api/flow/{a}/runs")).await?;
    let absent = stack
        .get(
            &limited,
            &format!("/api/flow/{}/runs", uuid::Uuid::new_v4()),
        )
        .await?;
    anyhow::ensure!(
        foreign.status == absent.status && foreign.status == 404,
        "path project A with a token for B answered {} {}, an unknown project {}",
        foreign.status,
        foreign.text,
        absent.status
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn the_builtin_mcp_server_accepts_its_configured_token() -> anyhow::Result<()> {
    let secret = "mcp-test-token-0123456789abcdef";
    let stack = Stack::start_with(vec![(
        "SCARLETT_MCP_BEARER_TOKEN".to_owned(),
        secret.to_owned(),
    )])
    .await?;
    let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}});
    let with = stack
        .send(
            &Caller::Anonymous,
            "POST",
            "/api/mcp/builtin",
            Some(initialize.to_string().into_bytes()),
            "application/json",
            &[
                ("authorization", &format!("Bearer {secret}")),
                ("accept", "application/json, text/event-stream"),
            ],
        )
        .await?;
    anyhow::ensure!(with.status == 200, "{} {}", with.status, with.text);
    let without = stack
        .post(&Caller::Anonymous, "/api/mcp/builtin", &initialize)
        .await?;
    anyhow::ensure!(matches!(without.status, 401 | 403), "{}", without.status);
    Ok(())
}
