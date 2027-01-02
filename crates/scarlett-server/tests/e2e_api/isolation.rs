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

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    let token = stack.token(&[project]).await?;
    Ok(Caller::token(&token, project))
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
    let a = member(&stack, "iso-a").await?;
    let b = member(&stack, "iso-b").await?;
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

async fn register_provider(stack: &Stack, _caller: &Caller) -> anyhow::Result<()> {
    let call = stack
        .post(
            &Caller::local(),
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
    let a = member(&stack, "run-a").await?;
    let b = member(&stack, "run-b").await?;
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
    let a = member(&stack, "trace-a").await?;
    let b = member(&stack, "trace-b").await?;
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

async fn suspended_run(
    stack: &Stack,
    who: &Caller,
    agent: &str,
) -> anyhow::Result<(String, String, Value)> {
    let body = json!({"id":agent,"name":agent,"instructions":"Use the tool.","model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true,
        "tools":{"list-available-workflows":{"description":"Lists workflows","requireApproval":true}}});
    let saved = stack.post(who, "/api/stored/agents", &body).await?;
    anyhow::ensure!(saved.status == 200, "{}", saved.text);
    stack
        .provider()
        .script([Reply::tool("list-available-workflows", json!({}))]);
    let path = format!("/api/agents/{agent}/stream");
    let streamed = stack
        .post(
            who,
            &path,
            &json!({"messages":[{"role":"user","content":"go"}]}),
        )
        .await?;
    anyhow::ensure!(streamed.status == 200, "{}", streamed.text);
    let waiting = stack
        .get(who, &format!("/api/agents/{agent}/suspended-runs"))
        .await?;
    let run = waiting.json.pointer("/runs/0/runId").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("missing run: {}", waiting.text))?;
    let call = &waiting.json["runs"][0]["toolCalls"][0];
    let id = call["toolCallId"].as_str().ok_or_else(|| anyhow::anyhow!("missing call: {}", waiting.text))?;
    anyhow::ensure!(call["approvalBinding"].is_object(), "missing binding: {}", waiting.text);
    Ok((run.to_owned(), id.to_owned(), call["approvalBinding"].clone()))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn another_project_cannot_abort_approve_or_resume_a_foreign_run() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = stack.project("abort-a").await?;
    let b = stack.project("abort-b").await?;
    let owner = Caller::token(&stack.token(&[a, b]).await?, a);
    let other = Caller::token(&stack.token(&[a, b]).await?, b);
    register_provider(&stack, &Caller::local()).await?;
    let (run, call, binding) = suspended_run(&stack, &owner, "iso-runner").await?;
    let mut failures = Vec::new();
    let approval = json!({"runId":run,"toolCallId":call,"approvalBinding":binding});
    let listed = stack
        .get(&other, "/api/agents/iso-runner/suspended-runs")
        .await?;
    if listed.text.contains(&run) {
        failures.push(format!(
            "a user in both projects sees A's suspended run from B: {}",
            listed.text
        ));
    }
    for (method, path, body) in [
        (
            "POST",
            format!("/api/agents/iso-runner/runs/{run}/abort"),
            json!({}),
        ),
        (
            "POST",
            "/api/agents/iso-runner/approve-tool-call".to_owned(),
            approval.clone(),
        ),
        (
            "POST",
            "/api/agents/iso-runner/decline-tool-call".to_owned(),
            approval.clone(),
        ),
    ] {
        let foreign = stack.call(&other, method, &path, Some(&body)).await?;
        if foreign.status != 404 {
            failures.push(format!(
                "B {method} {path} answered {} {}",
                foreign.status, foreign.text
            ));
        }
    }
    let still = stack
        .get(&owner, "/api/agents/iso-runner/suspended-runs")
        .await?;
    if !still.text.contains(&run) {
        failures.push(format!(
            "A's run disappeared after B's attempts: {}",
            still.text
        ));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_controller_sessions_and_threads_belong_to_their_project() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = stack.project("ctl-a").await?;
    let b = stack.project("ctl-b").await?;
    let owner = Caller::token(&stack.token(&[a]).await?, a);
    let other = Caller::token(&stack.token(&[b]).await?, b);
    let base = "/api/agent-controller/code/sessions";
    let created = stack
        .post(
            &owner,
            base,
            &json!({"sessionId":"iso-session","threadId":"iso-ctl-thread","resourceId":"local"}),
        )
        .await?;
    anyhow::ensure!(created.status == 200, "{} {}", created.status, created.text);
    let mut failures = Vec::new();
    for (method, path) in [
        (
            "GET",
            "/api/agent-controller/code/sessions/iso-session/threads".to_owned(),
        ),
        (
            "DELETE",
            "/api/agent-controller/code/sessions/iso-session/threads/iso-ctl-thread".to_owned(),
        ),
        (
            "POST",
            "/api/agent-controller/code/sessions/iso-session/abort".to_owned(),
        ),
        (
            "POST",
            "/api/agent-controller/code/sessions/iso-session/goal".to_owned(),
        ),
    ] {
        let foreign = stack.call(&other, method, &path, Some(&json!({}))).await?;
        let absent = stack
            .call(
                &other,
                method,
                &path.replace("iso-session", "no-session"),
                Some(&json!({})),
            )
            .await?;
        if foreign.status != absent.status || foreign.status != 404 {
            failures.push(format!(
                "B {method} {path}: {} vs missing session {}",
                foreign.status, absent.status
            ));
        }
    }
    let active = stack
        .get(&other, "/api/agent-controller/code/active-runs")
        .await?;
    if active.text.contains("iso-session") {
        failures.push(format!("B's active runs show A's session: {}", active.text));
    }
    let thread = stack
        .get(&owner, "/api/memory/threads/iso-ctl-thread")
        .await?;
    if thread.status != 200 {
        failures.push(format!(
            "a session's thread is not visible to its own project: {}",
            thread.status
        ));
    }
    let kept = stack
        .get(
            &owner,
            "/api/agent-controller/code/sessions/iso-session/threads",
        )
        .await?;
    if !kept.text.contains("iso-ctl-thread") {
        failures.push(format!("A's thread was changed by B: {}", kept.text));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn a_schedule_cannot_target_another_projects_agent_or_workflow() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = member(&stack, "sched-a").await?;
    let b = member(&stack, "sched-b").await?;
    register_provider(&stack, &a).await?;
    let agent = families().remove(0).body;
    anyhow::ensure!(stack.post(&a, "/api/stored/agents", &agent).await?.status == 200);
    let workflow = families().remove(1).body;
    anyhow::ensure!(
        stack
            .post(&a, "/api/stored/workflows", &workflow)
            .await?
            .status
            == 200
    );
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64
        + 3_600_000;
    let mut failures = Vec::new();
    for (what, body, missing) in [
        (
            "agent",
            json!({"agentId":"iso-agent","prompt":"x","runAt":at}),
            json!({"agentId":"no-such-agent","prompt":"x","runAt":at}),
        ),
        (
            "workflow",
            json!({"workflowId":"iso-workflow","runAt":at,"inputData":{"name":"x"}}),
            json!({"workflowId":"no-such-workflow","runAt":at,"inputData":{"name":"x"}}),
        ),
    ] {
        let foreign = stack.post(&b, "/api/schedules", &body).await?;
        let absent = stack.post(&b, "/api/schedules", &missing).await?;
        if foreign.status != absent.status || !(400..500).contains(&foreign.status) {
            failures.push(format!(
                "B scheduling A's {what}: {} {} vs missing {}",
                foreign.status, foreign.text, absent.status
            ));
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

const UPGRADE: [(&str, &str); 4] = [
    ("connection", "Upgrade"),
    ("upgrade", "websocket"),
    ("sec-websocket-version", "13"),
    ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
];

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn browser_and_terminal_sockets_work_without_a_project_header_and_refuse_strangers()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = stack.project("ws-a").await?;
    let owner = Caller::token(&stack.token(&[a]).await?, a);
    let run = {
        let made = stack
            .post(&owner, "/api/v1/runs", &json!({"version":1,"cwd":"/work","target":{"path":"e2e.yaml"},"workflows":{"e2e.yaml":{"source":"version: scarlett/v1\nname: e2e\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n","files":{}}}}))
            .await?;
        made.json["id"].as_str().unwrap_or_default().to_owned()
    };
    let mut failures = Vec::new();
    let browser = Caller::local();
    let terminal = format!("/api/v1/runs/{run}/terminal");
    let socket = stack
        .send(
            &browser,
            "GET",
            &terminal,
            None,
            "application/json",
            &UPGRADE,
        )
        .await?;
    if matches!(socket.status, 400 | 401 | 501) {
        failures.push(format!(
            "terminal upgrade from a browser-style request answered {} {}",
            socket.status, socket.text
        ));
    }
    let stranger = Caller::Anonymous;
    let refused = stack
        .send(
            &stranger,
            "GET",
            &terminal,
            None,
            "application/json",
            &UPGRADE,
        )
        .await?;
    if refused.status == 101 {
        failures.push("terminal upgrade succeeded for a foreign origin".to_owned());
    }
    let ticket = stack
        .post(&owner, "/api/agents/any/browser/stream-ticket", &json!({}))
        .await?;
    if let Some(value) = ticket.json["ticket"].as_str() {
        let path = format!("/browser/any/stream?threadId=t&ticket={value}");
        let plain = stack
            .send(&browser, "GET", &path, None, "application/json", &UPGRADE)
            .await?;
        if matches!(plain.status, 400 | 401) {
            failures.push(format!(
                "a ticketed browser stream answered {} {} without a project header",
                plain.status, plain.text
            ));
        }
        let replay = stack
            .send(&browser, "GET", &path, None, "application/json", &UPGRADE)
            .await?;
        if replay.status == 101 {
            failures.push("a one-use ticket opened a second stream".to_owned());
        }
    } else {
        failures.push(format!(
            "no stream ticket: {} {}",
            ticket.status, ticket.text
        ));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn proxied_requests_with_spoofed_local_headers_are_not_treated_as_the_local_operator()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let mut failures = Vec::new();
    let spoofs: [(&str, &[(&str, &str)]); 3] = [
        (
            "localhost host and origin behind a proxy",
            &[
                ("host", "localhost"),
                ("origin", "http://localhost"),
                ("x-forwarded-for", "203.0.113.9"),
                ("x-forwarded-host", "scarlett.example.com"),
            ],
        ),
        (
            "foreign host behind a proxy",
            &[
                ("host", "scarlett.example.com"),
                ("x-forwarded-for", "203.0.113.9"),
                ("x-forwarded-proto", "https"),
            ],
        ),
        (
            "forwarded header alone",
            &[(
                "forwarded",
                "for=203.0.113.9;host=scarlett.example.com;proto=https",
            )],
        ),
    ];
    let base = stack.base();
    let plain = stack
        .send(
            &Caller::bare(),
            "GET",
            "/api/v1/user",
            None,
            "application/json",
            &[("origin", base.as_str())],
        )
        .await?;
    if plain.status != 200 {
        failures.push(format!(
            "a direct loopback request with a matching Origin is the local operator and must be served, got {}",
            plain.status
        ));
    }
    for path in [
        "/api/v1/user",
        "/api/v1/auth/me",
        "/api/v1/auth/sessions",
        "/api/stored/agents",
    ] {
        for (label, headers) in spoofs {
            let call = stack
                .send(
                    &Caller::bare(),
                    "GET",
                    path,
                    None,
                    "application/json",
                    headers,
                )
                .await?;
            if !matches!(call.status, 401 | 403) {
                failures.push(format!(
                    "{label}: GET {path} answered {} {}",
                    call.status, call.text
                ));
            }
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
