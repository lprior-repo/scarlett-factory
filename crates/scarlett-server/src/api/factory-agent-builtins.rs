use serde_json::{Map, Value, json};

fn tool(id: &str, description: &str, properties: Value, required: &[&str], output: Value) -> Value {
    let mut schema = json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema",
        "type":"object",
        "properties":properties,
        "additionalProperties":false
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({
        "id":id,
        "description":description,
        "inputSchema":json!({"json":schema}).to_string(),
        "outputSchema":json!({"json":output}).to_string(),
        "requireApproval":false
    })
}

fn code_tools() -> Vec<Value> {
    let workspace_tools = vec![
        tool(
            "view",
            "Read a file from the workspace filesystem. Text files come back as text; supported media files return a native file part, and binary files return metadata.",
            json!({
                "path":{"type":"string","description":"The path to the file to read."},
                "offset":{"type":"integer","minimum":1},
                "limit":{"type":"integer","minimum":1},
                "showLineNumbers":{"type":"boolean"},
                "encoding":{"type":"string","enum":["utf-8","utf8","base64","hex","binary"]}
            }),
            &["path"],
            json!({"anyOf":[{"type":"string"},{"type":"object"}]}),
        ),
        tool(
            "file_stat",
            "Get file or directory metadata from the workspace, including existence, type, size, and modification time.",
            json!({"path":{"type":"string","minLength":1}}),
            &["path"],
            json!({"type":"string"}),
        ),
        tool(
            "find_files",
            "List and filter files and directories in the active workspace.",
            json!({"path":{"type":"string"},"pattern":{"type":["string","array"]},"maxDepth":{"type":"integer"},"showHidden":{"type":"boolean"},"dirsOnly":{"type":"boolean"},"exclude":{"type":"string"},"extension":{"type":"string"},"respectGitignore":{"type":"boolean"}}),
            &[],
            json!({"type":"string"}),
        ),
        tool(
            "search_content",
            "Search workspace file contents using a regular expression and return matching lines.",
            json!({"pattern":{"type":"string","minLength":1},"path":{"type":"string"},"contextLines":{"type":"integer","minimum":0},"maxCount":{"type":"integer","minimum":1},"caseSensitive":{"type":"boolean"}}),
            &["pattern"],
            json!({"type":"string"}),
        ),
    ];
    let browser_tools = [
        (
            "browser_goto",
            "Navigate the browser to an HTTP or HTTPS URL.",
            json!({"url":{"type":"string","format":"uri"}}),
            &["url"][..],
        ),
        (
            "browser_back",
            "Go back one page in the browser history.",
            json!({}),
            &[][..],
        ),
        (
            "browser_snapshot",
            "Read the current page's accessibility tree.",
            json!({}),
            &[][..],
        ),
        (
            "browser_screenshot",
            "Capture the current viewport as a base64 JPEG.",
            json!({}),
            &[][..],
        ),
        (
            "browser_close",
            "Close the current browser and its isolated profile.",
            json!({}),
            &[][..],
        ),
    ]
    .into_iter()
    .map(|(id, description, properties, required)| {
        let mut definition = tool(
            id,
            description,
            properties,
            required,
            json!({"type":"object"}),
        );
        if id == "browser_goto" {
            definition["inputSchema"] = json!(
                json!({"json": {
                    "$schema":"https://json-schema.org/draft/2020-12/schema",
                    "type":"object","properties":{"url":{"type":"string","format":"uri"}},
                    "required":["url"],"additionalProperties":false
                }})
                .to_string()
            );
        }
        definition
    })
    .collect::<Vec<_>>();
    let task_fields = json!({
        "id":{"type":"string","minLength":1,"description":"Stable task identifier; preserve it across updates."},
        "content":{"type":"string","minLength":1,"description":"Task description in imperative form."},
        "activeForm":{"type":"string","minLength":1,"description":"Present-continuous form shown while the task is active."},
        "status":{"type":"string","enum":["pending","in_progress","completed"]}
    });
    let inbox_action =
        json!({"type":"string","enum":["list","read","markSeen","dismiss","archive","search"]});
    let mut tools = vec![
        tool(
            "request_access",
            "Request permission to access a directory outside the current project. Use this when a requested read or write is outside the project root; access only continues if the user approves.",
            json!({"path":{"type":"string","minLength":1,"description":"The absolute path to the directory you need access to."},"reason":{"type":"string","minLength":1,"description":"Brief explanation of why you need access to the directory."}}),
            &["path", "reason"],
            empty_schema(),
        ),
        tool(
            "task_write",
            "Create and manage a structured task list for your current coding session. Pass the full task list each time; this replaces the previous list. Use stable unique IDs, imperative task descriptions, and present-continuous active forms. Use task_update for targeted changes and task_check before finishing tracked work.",
            json!({"tasks":{"type":"array","items":{"type":"object","properties":task_fields,"required":["content","status","activeForm"],"additionalProperties":false}}}),
            &["tasks"],
            json!({"type":"object","properties":{"content":{"type":"string"},"tasks":{"type":"array","items":{"type":"object"}}}}),
        ),
        tool(
            "task_update",
            "Update one task in the current task list by stable ID. Include only the fields that changed; use task_complete when only marking a task completed.",
            task_fields,
            &["id"],
            json!({"type":"object","properties":{"content":{"type":"string"},"tasks":{"type":"array","items":{"type":"object"}}}}),
        ),
        tool(
            "task_complete",
            "Mark one task completed by stable ID.",
            json!({"id":{"type":"string","minLength":1}}),
            &["id"],
            json!({"type":"object","properties":{"content":{"type":"string"},"tasks":{"type":"array","items":{"type":"object"}}}}),
        ),
        tool(
            "task_check",
            "Check the completion status of the current task list before finishing tracked work.",
            json!({}),
            &[],
            json!({
                "type":"object",
                "properties":{
                    "content":{"type":"string"},
                    "tasks":{"type":"array","items":{"type":"object"}},
                    "summary":{"type":"object"},
                    "incompleteTasks":{"type":"array","items":{"type":"object"}}
                }
            }),
        ),
        tool(
            "notification-inbox",
            "Inspect and manage the current thread notification inbox. List, read, mark seen, dismiss, archive, or search notifications. Listing, reading, or searching automatically marks returned unread notifications as seen.",
            json!({
                "action":inbox_action,
                "threadId":{"type":"string"},
                "id":{"type":"string"},
                "status":{"type":"string","enum":["pending","delivered","seen","dismissed","archived","discarded","failed"]},
                "priority":{"type":"string","enum":["low","medium","high","urgent"]},
                "source":{"type":"string"},
                "query":{"type":"string"},
                "limit":{"type":"integer","minimum":1,"maximum":1000}
            }),
            &["action"],
            json!({"type":"object"}),
        ),
        tool(
            "create-workflow",
            "Build and save a Dynamic Workflow on behalf of the user. Pass the user request verbatim; a focused workflow builder handles discovery, construction, and persistence.",
            json!({"request":{"type":"string","minLength":1}}),
            &["request"],
            json!({"type":"object","properties":{"summary":{"type":"string"},"workflowId":{"type":"string"}},"required":["summary"]}),
        ),
        tool(
            "list-workflows",
            "List active Dynamic Workflows persisted to storage. Returns the id, description, and status for each.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"workflows":{"type":"array","items":{"type":"object"}},"total":{"type":"number"}},"required":["workflows","total"]}),
        ),
        tool(
            "get-workflow",
            "Return a stored workflow definition, including its input/output schemas and step graph.",
            json!({"id":{"type":"string","minLength":1}}),
            &["id"],
            json!({"type":"object"}),
        ),
        tool(
            "run-workflow",
            "Run a saved workflow by ID with input data and return its result inline.",
            json!({"workflowId":{"type":"string","description":"The id of the saved workflow to run."},"inputData":{"description":"The input object the workflow consumes. Must match the workflow inputSchema."}}),
            &["workflowId", "inputData"],
            json!({"type":"object","properties":{"status":{"type":"string"},"result":{},"error":{}},"required":["status"]}),
        ),
        tool(
            "delete-workflow",
            "Remove a saved workflow definition. This operation is idempotent.",
            json!({"id":{"type":"string","minLength":1}}),
            &["id"],
            json!({"type":"object","properties":{"ok":{"type":"boolean","const":true},"id":{"type":"string"}},"required":["ok","id"]}),
        ),
    ];
    tools.extend(workspace_tools);
    tools.extend(browser_tools);
    tools
}

fn empty_schema() -> Value {
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object"})
}

fn builder_tools() -> Vec<Value> {
    let object = json!({"type":"object"});
    vec![
        tool(
            "list-available-agents",
            "Returns the agents currently registered on the Scarlett instance. The agent ids returned here are the only valid values you can put in `{ type: \"agent\", agentId }` graph entries. `outputShape` describes the default text output; an entry-level `outputSchema` replaces that default with structured output.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"agents":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"outputShape":{"type":"string"}},"required":["id","outputShape"],"additionalProperties":false}}},"required":["agents"],"additionalProperties":false}),
        ),
        tool(
            "list-available-classifiers",
            "Returns configured classifiers registered on the Scarlett instance. The ids returned here are the only valid values for `{ type: \"classifier\", classifierId }` entries. Each row includes question metadata and stable output paths for routing with conditional entries.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"classifiers":{"type":"array","items":{"type":"object"}}},"required":["classifiers"]}),
        ),
        tool(
            "list-available-tools",
            "Returns the tools currently registered on the Scarlett instance. The tool ids returned here are the only valid values you can put in `{ type: \"tool\", toolId }` graph entries. Each row includes `inputSchema` and `outputSchema` as JSON Schema — read them to know what fields the tool accepts and emits; never invent field names.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"tools":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputSchema":{},"outputSchema":{}},"required":["id"],"additionalProperties":false}}},"required":["tools"],"additionalProperties":false}),
        ),
        tool(
            "list-available-workflows",
            "Returns the workflows currently registered on the Scarlett instance (both code-defined and dynamic). The ids returned here are the only valid values you can put in `{ type: \"workflow\", workflowId }` graph entries. Each row includes `inputSchema` and `outputSchema` as JSON Schema — read them to know what shape the nested workflow expects and produces; never invent field names.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"workflows":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputSchema":{},"outputSchema":{}},"required":["id"],"additionalProperties":false}}},"required":["workflows"],"additionalProperties":false}),
        ),
        tool(
            "save-workflow",
            "Persist a Dynamic Workflow definition and live-register it on the running Scarlett instance. Supports all ten persisted graph families: agent, tool, mapping, nested workflow, parallel, foreach, sleep, sleepUntil, conditional, and loop. Conditional and loop entries require declarative predicates; JS closures cannot round-trip through storage. After this returns, the workflow is immediately runnable. Call it exactly once with the complete definition; there is no incremental save API.",
            json!({
                "id":{"type":"string","minLength":1}, "description":{"type":"string"},
                "metadata":object, "inputSchema":object, "outputSchema":object,
                "requestContextSchema":object, "stateSchema":object,
                "graph":{"type":"array","items":object},
                "schedule":{"oneOf":[object,{"type":"array","items":object}]}
            }),
            &["id", "inputSchema", "outputSchema", "graph"],
            json!({"type":"object","properties":{"ok":{"type":"boolean"},"id":{"type":"string"}}}),
        ),
    ]
}

pub(super) fn registry() -> Value {
    let mut agents = Map::new();
    let mut tools = Map::new();
    for (id, name, description, instructions, skills_format, definitions) in [
        (
            "code-agent",
            "Code Agent",
            "You are Scarlett Code, an interactive CLI coding agent that helps users with software engineering tasks.",
            "You are Scarlett Code, an interactive CLI coding agent that helps users with software engineering tasks.\n\n# Environment\nWorking directory: (no workspace attached)\nProject: unknown\nNot a git repository\nPlatform: linux\nCommon binaries: \nDate: ",
            "native-v2",
            code_tools(),
        ),
        (
            "workflow-builder",
            "Workflow Builder",
            "Turns plain-language workflow descriptions into runnable, persisted workflow definitions.",
            "# Persisted workflow authoring contract\n\nA persisted workflow is a JSON-safe static graph. The supported entry types are agent, tool, classifier, mapping, nested workflow, parallel, foreach, sleep, sleepUntil, declarative conditional, and declarative loop. Closure mappings, function predicates, callbacks, and arbitrary executable functions are unsupported.\n\nEvery adjacent step must compose exactly: the previous output shape must satisfy the next input schema. Agent inputs are always { prompt: string }. Insert a mapping step whenever shapes differ; never rely on implicit coercion. A mapping's output keys are the top-level keys of its JSON-encoded mapConfig. Persisted mappings only select, rename, template, or provide constant values.\n\nDiscover registered agents, classifiers, tools, and workflows before authoring. Read their schemas; do not invent IDs or fields. Validate the complete graph against every adjacent schema, then call save-workflow exactly once with the complete definition. Confirm persistence succeeded before claiming the workflow is runnable.",
            "native-v2",
            builder_tools(),
        ),
    ] {
        let mut registered = Map::new();
        for definition in definitions {
            if let Some(id) = definition["id"].as_str() {
                let key = if id == "notification-inbox" {
                    "notification_inbox"
                } else {
                    id
                };
                tools.insert(key.to_owned(), definition.clone());
                registered.insert(key.to_owned(), definition);
            }
        }
        agents.insert(id.to_owned(), json!({
            "id":id, "name":name, "description":description, "source":"code", "supportsMemory":true,
            "instructions":format!("{instructions}\nCommon binaries: \nDate: {}\n", chrono::Utc::now().date_naive()),
            "tools":registered, "agents":{}, "workflows":{}, "skills":[],
            "skills_format":skills_format,
            "workspaceTools":if id == "code-agent" { &["view", "file_stat", "find_files", "search_content"][..] } else { &[][..] },
            "browserTools":if id == "code-agent" { &["browser_goto", "browser_back", "browser_snapshot", "browser_screenshot", "browser_close"][..] } else { &[][..] },
            "hasBrowser":id == "code-agent",
            "inputProcessors":[],
            "outputProcessors":[],
            "defaultOptions":{}, "defaultGenerateOptionsLegacy":{}, "defaultStreamOptionsLegacy":{}, "hasDraft":false
        }));
    }
    let mut registry_tools = Map::new();
    for (_id, agent) in &agents {
        if let Some(assigned) = agent.get("tools").and_then(Value::as_object) {
            registry_tools.extend(
                assigned
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
        }
    }
    json!({
        "agents":agents, "agentDetails":agents, "partialAgents":agents,
        "tools":registry_tools, "toolDetails":tools,
        "memoryResolution":{"workflow-builder":"none","code-agent":"threw"}
    })
}
