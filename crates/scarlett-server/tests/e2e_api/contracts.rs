use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Stack};

#[derive(Clone, Copy)]
enum Shape {
    Str,
    Int,
    Bool,
    Date,
    Obj,

    Pagination,
    Opt(&'static Shape),
}

const STR: Shape = Shape::Str;
const OBJ: Shape = Shape::Obj;

fn conforms(value: &Value, shape: Shape) -> bool {
    match shape {
        Shape::Str => value.is_string(),
        Shape::Int => value.is_i64() || value.is_u64(),
        Shape::Bool => value.is_boolean(),
        Shape::Date => {
            value.as_i64().is_some()
                || value.as_str().is_some_and(|text| {
                    text.len() >= 10 && text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-'
                })
        }
        Shape::Obj => value.is_object(),

        Shape::Pagination => {
            value["total"].is_number()
                && value["page"].is_number()
                && (value["perPage"].is_number() || value["perPage"] == false)
                && value["hasMore"].is_boolean()
        }
        Shape::Opt(inner) => value.is_null() || conforms(value, *inner),
    }
}

fn check(what: &str, value: &Value, fields: &[(&str, Shape, bool)], failures: &mut Vec<String>) {
    for (key, shape, required) in fields {
        match value.get(*key) {
            None | Some(Value::Null) if !required => {}
            None => failures.push(format!("{what}: missing field `{key}` in {value}")),
            Some(found) if !conforms(found, *shape) => {
                failures.push(format!("{what}: field `{key}` has the wrong type: {found}"))
            }
            _ => {}
        }
    }
}

struct Resource {
    name: &'static str,
    collection: &'static str,
    list_key: &'static str,
    create: Value,
    id: &'static str,
    bad_creates: Vec<Value>,
    update: Value,
    updated: (&'static str, Value),
    fields: Vec<(&'static str, Shape, bool)>,
    paginated: bool,
    delete_shape: bool,
    by_status: bool,
}

fn record() -> Vec<(&'static str, Shape, bool)> {
    vec![
        ("id", STR, true),
        ("createdAt", Shape::Date, true),
        ("updatedAt", Shape::Date, true),
    ]
}

fn resources() -> Vec<Resource> {
    let mut agent = record();
    agent.extend([
        ("status", STR, true),
        ("name", STR, true),
        ("instructions", Shape::Opt(&STR), false),
        ("model", OBJ, true),
    ]);
    let mut skill = record();
    skill.extend([
        ("status", STR, true),
        ("name", STR, true),
        ("description", STR, true),
        ("instructions", STR, true),
    ]);
    let mut workspace = record();
    workspace.extend([("status", STR, true), ("name", STR, true)]);
    let mut dataset = record();
    dataset.extend([("name", STR, true), ("version", Shape::Int, true)]);
    let mut thread = record();
    thread.extend([("resourceId", STR, true), ("title", STR, false)]);
    let mut mcp = record();
    mcp.extend([
        ("status", STR, true),
        ("name", STR, true),
        ("servers", OBJ, true),
    ]);
    let mut prompt = record();
    prompt.extend([
        ("status", STR, true),
        ("name", STR, true),
        ("content", STR, true),
    ]);
    let mut scorer = record();
    scorer.extend([
        ("status", STR, true),
        ("name", STR, true),
        ("type", STR, true),
    ]);
    vec![
        Resource {
            name: "stored agent",
            collection: "/api/stored/agents",
            list_key: "agents",
            create: json!({"id":"c-agent","name":"Contract agent","description":"first","instructions":"Answer briefly.","model":{"provider":"scripted","name":"scripted"},"autoPublish":true}),
            id: "c-agent",
            bad_creates: vec![
                json!({"id":"bad-agent"}),
                json!({"id":"bad-agent","name":"x","instructions":"i"}),
            ],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: agent,
            paginated: true,
            delete_shape: true,
            by_status: true,
        },
        Resource {
            name: "stored skill",
            collection: "/api/stored/skills",
            list_key: "skills",
            create: json!({"id":"c-skill","name":"Contract skill","description":"first","instructions":"Do it."}),
            id: "c-skill",
            bad_creates: vec![
                json!({"id":"bad-skill","name":"x"}),
                json!({"id":"bad-skill","name":"x","description":"d","instructions":5}),
            ],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: skill,
            paginated: true,
            delete_shape: true,
            by_status: true,
        },
        Resource {
            name: "stored workspace",
            collection: "/api/stored/workspaces",
            list_key: "workspaces",
            create: json!({"id":"c-space","name":"Contract workspace","description":"first"}),
            id: "c-space",
            bad_creates: vec![
                json!({"id":"bad-space"}),
                json!({"id":"bad-space","name":7}),
            ],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: workspace,
            paginated: true,
            delete_shape: true,
            by_status: true,
        },
        Resource {
            name: "stored mcp client",
            collection: "/api/stored/mcp-clients",
            list_key: "mcpClients",
            create: json!({"id":"c-mcp","name":"Contract MCP","description":"first","servers":{"docs":{"type":"http","url":"https://example.invalid/mcp"}}}),
            id: "c-mcp",
            bad_creates: vec![
                json!({"id":"bad-mcp","name":"x"}),
                json!({"id":"bad-mcp","name":"x","servers":{"s":{"type":"carrier-pigeon"}}}),
            ],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: mcp,
            paginated: true,
            delete_shape: true,
            by_status: true,
        },
        Resource {
            name: "stored prompt block",
            collection: "/api/stored/prompt-blocks",
            list_key: "promptBlocks",
            create: json!({"id":"c-prompt","name":"Contract prompt","description":"first","content":"Hello {{name}}"}),
            id: "c-prompt",
            bad_creates: vec![
                json!({"id":"bad-prompt","name":"x"}),
                json!({"id":"bad-prompt","name":"x","content":4}),
            ],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: prompt,
            paginated: true,
            delete_shape: true,
            by_status: true,
        },
        Resource {
            name: "stored scorer",
            collection: "/api/stored/scorers",
            list_key: "scorerDefinitions",
            create: json!({"id":"c-scorer","name":"Contract scorer","description":"first","type":"llm-judge","instructions":"Rate the answer.","scoreRange":{"min":0,"max":1},"model":{"provider":"scripted","name":"scripted"}}),
            id: "c-scorer",
            bad_creates: vec![
                json!({"id":"bad-scorer","name":"x"}),
                json!({"id":"bad-scorer","name":"x","type":"not-a-type"}),
            ],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: scorer,
            paginated: true,
            delete_shape: true,
            by_status: true,
        },
        Resource {
            name: "dataset",
            collection: "/api/datasets",
            list_key: "datasets",
            create: json!({"name":"Contract dataset","description":"first","metadata":{"k":"v"}}),
            id: "",
            bad_creates: vec![json!({"description":"no name"}), json!({"name":9})],
            update: json!({"description":"second"}),
            updated: ("description", json!("second")),
            fields: dataset,
            paginated: false,
            delete_shape: false,
            by_status: false,
        },
        Resource {
            name: "memory thread",
            collection: "/api/memory/threads",
            list_key: "threads",
            create: json!({"resourceId":"c-resource","title":"Contract thread","threadId":"c-thread","metadata":{"k":"v"}}),
            id: "c-thread",
            bad_creates: vec![json!({"title":"no resource"}), json!({"resourceId":3})],
            update: json!({"title":"second"}),
            updated: ("title", json!("second")),
            fields: thread,
            paginated: true,
            delete_shape: false,
            by_status: false,
        },
    ]
}

fn stat(call: &Call, want: u16, what: &str, failures: &mut Vec<String>) -> bool {
    let ok = call.status == want;
    if !ok {
        failures.push(format!(
            "{what}: expected {want}, got {} {}",
            call.status, call.text
        ));
    }
    ok
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn create_read_update_delete_keeps_what_was_sent_and_matches_the_upstream_shape()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("contracts").await?;
    let owner = Caller::token(&stack.token(&[project]).await?, project);
    let mut failures = Vec::new();
    for resource in resources() {
        let name = resource.name;
        for (index, bad) in resource.bad_creates.iter().enumerate() {
            let refused = stack.post(&owner, resource.collection, bad).await?;
            let error_field = refused.json.get("error").is_some_and(|v| v.is_string());
            if !(refused.status == 400 || refused.status == 422) || !error_field {
                failures.push(format!(
                    "{name}: bad create #{index} answered {} (error field: {error_field}) {}",
                    refused.status, refused.text
                ));
            }
        }
        let created = stack
            .post(&owner, resource.collection, &resource.create)
            .await?;
        if !stat(&created, 200, &format!("{name} create"), &mut failures) {
            failures.push(format!(
                "{name}: create stage failed, skipping remaining stages for this resource"
            ));
            continue;
        }
        check(
            &format!("{name} create response"),
            &created.json,
            &resource.fields,
            &mut failures,
        );
        let id = created.json["id"].as_str().unwrap_or_default().to_owned();
        if !resource.id.is_empty() && id != resource.id {
            failures.push(format!(
                "{name}: id {id} is not the requested {}",
                resource.id
            ));
        }
        let item = format!("{}/{}", resource.collection, id);
        let read = stack.get(&owner, &item).await?;
        if stat(&read, 200, &format!("{name} read"), &mut failures) {
            check(
                &format!("{name} read"),
                &read.json,
                &resource.fields,
                &mut failures,
            );
            if let Some(sent) = resource.create.as_object() {
                for (key, value) in sent {
                    if key == "autoPublish" || key == "threadId" || key == "id" {
                        continue;
                    }
                    if read.json.get(key) != Some(value) {
                        failures.push(format!(
                            "{name}: sent {key}={value} but read back {}",
                            read.json.get(key).unwrap_or(&Value::Null)
                        ));
                    }
                }
            }
        }
        let list_path = if resource.by_status {
            format!(
                "{}?status={}",
                resource.collection,
                created.json["status"].as_str().unwrap_or("draft")
            )
        } else {
            resource.collection.to_owned()
        };
        let listed = stack.get(&owner, &list_path).await?;
        if stat(&listed, 200, &format!("{name} list"), &mut failures) {
            let rows = listed.json[resource.list_key].as_array();
            if rows.is_none_or(|rows| !rows.iter().any(|row| row["id"] == id)) {
                failures.push(format!(
                    "{name}: list `{}` lacks {id}: {}",
                    resource.list_key, listed.text
                ));
            }
            let pagination = if resource.paginated {
                &listed.json
            } else {
                &listed.json["pagination"]
            };
            if !conforms(pagination, Shape::Pagination) {
                failures.push(format!("{name}: list pagination wrong: {}", listed.text));
            }
        }
        let changed = stack
            .call(&owner, "PATCH", &item, Some(&resource.update))
            .await?;
        if stat(&changed, 200, &format!("{name} update"), &mut failures) {
            let again = stack.get(&owner, &item).await?;
            if again.json[resource.updated.0] != resource.updated.1 {
                failures.push(format!(
                    "{name}: update not visible: {}={} in {}",
                    resource.updated.0, resource.updated.1, again.text
                ));
            }
            if again.json["name"] != read.json["name"] && resource.update.get("name").is_none() {
                failures.push(format!("{name}: update changed the name: {}", again.text));
            }
        }
        let removed = stack.delete(&owner, &item).await?;
        if stat(&removed, 200, &format!("{name} delete"), &mut failures) && resource.delete_shape {
            check(
                &format!("{name} delete response"),
                &removed.json,
                &[("success", Shape::Bool, true), ("message", STR, true)],
                &mut failures,
            );
        }
        let gone = stack.get(&owner, &item).await?;
        stat(
            &gone,
            404,
            &format!("{name} read after delete"),
            &mut failures,
        );
        let twice = stack.delete(&owner, &item).await?;
        stat(&twice, 404, &format!("{name} second delete"), &mut failures);
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
