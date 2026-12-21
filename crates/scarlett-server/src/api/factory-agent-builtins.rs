use serde_json::{Map, Value, json};

fn tool(id: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut schema =
        json!({"type":"object", "properties":properties, "additionalProperties":false});
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({"id":id, "description":description, "inputSchema":json!({"json":schema}).to_string()})
}

fn code_tools() -> Vec<Value> {
    let text = json!({"type":"string", "minLength":1});
    let fields = json!({
        "id":text, "content":text, "activeForm":text,
        "status":{"type":"string","enum":["pending","in_progress","completed"]}
    });
    vec![
        tool(
            "task_write",
            "Replace the task list.",
            json!({"tasks":{"type":"array","items":{
                "type":"object","properties":fields,"required":["content","status","activeForm"],
                "additionalProperties":false
            }}}),
            &["tasks"],
        ),
        tool("task_update", "Update a task by id.", fields, &["id"]),
        tool(
            "task_complete",
            "Complete a task by id.",
            json!({"id":text}),
            &["id"],
        ),
        tool("task_check", "Read the current task list.", json!({}), &[]),
    ]
}

fn builder_tools() -> Vec<Value> {
    let object = json!({"type":"object"});
    vec![
        tool(
            "list-available-agents",
            "List agents usable in workflows.",
            json!({}),
            &[],
        ),
        tool(
            "list-available-classifiers",
            "List registered classifiers.",
            json!({}),
            &[],
        ),
        tool(
            "list-available-tools",
            "List available tools and their inputs.",
            json!({}),
            &[],
        ),
        tool(
            "list-available-workflows",
            "List registered and active workflows.",
            json!({}),
            &[],
        ),
        tool(
            "save-workflow",
            "Validate and persist a workflow definition.",
            json!({
                "id":{"type":"string","minLength":1}, "description":{"type":"string"},
                "metadata":object, "inputSchema":object, "outputSchema":object,
                "requestContextSchema":object, "stateSchema":object,
                "graph":{"type":"array","items":object},
                "schedule":{"oneOf":[object,{"type":"array","items":object}]}
            }),
            &["id", "inputSchema", "outputSchema", "graph"],
        ),
    ]
}

pub(super) fn registry() -> Value {
    let mut agents = Map::new();
    let mut tools = Map::new();
    for (id, name, instructions, definitions) in [
        (
            "code-agent",
            "Code Agent",
            "Assist with local coding tasks. Verify changes before reporting success.",
            code_tools(),
        ),
        (
            "workflow-builder",
            "Workflow Builder",
            "Build persisted workflows. Discover available primitives before using them. Call save-workflow and check the result before claiming success.",
            builder_tools(),
        ),
    ] {
        let mut registered = Map::new();
        for definition in definitions {
            if let Some(key) = definition["id"].as_str() {
                tools.insert(key.to_owned(), definition.clone());
                registered.insert(key.to_owned(), definition);
            }
        }
        agents.insert(id.to_owned(), json!({
            "id":id, "name":name, "source":"code", "supportsMemory":true,
            "instructions":format!("{instructions}\nCommon binaries: \nDate: {}\n", chrono::Utc::now().date_naive()),
            "tools":registered, "agents":{}, "workflows":{}, "defaultOptions":{}
        }));
    }
    json!({
        "agents":agents, "agentDetails":agents, "partialAgents":agents,
        "tools":tools, "toolDetails":tools,
        "memoryResolution":{"workflow-builder":"none","code-agent":"threw"}
    })
}
