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
            "Search workspace files. Use decisionPackage for explained code matches, callers, effects, tests and history. Pin mandatoryPaths regardless of rank. Reuse pattern and evidenceRef to read full evidence in pages. Access is scoped to the project.",
            json!({
                "pattern":{"type":"string","minLength":1},"path":{"type":"string"},"contextLines":{"type":"integer","minimum":0},"maxCount":{"type":"integer","minimum":1},"caseSensitive":{"type":"boolean"},"literal":{"type":"boolean"},"structural":{"type":"boolean"},"symbol":{"type":"boolean"},"decisionPackage":{"type":"boolean"},"structuralPattern":{"type":"string"},"symbolName":{"type":"string"},
                "mandatoryPaths":{"type":"array","maxItems":8,"items":{"type":"string"}},
                "contextBytes":{"type":"integer","minimum":2048,"maximum":45056},
                "evidenceRef":{"type":"string"},"offset":{"type":"integer","minimum":0},
                "contract":{"type":"string"},"openDecisions":{"type":"array","items":{"type":"string"}},
                "observations":{"type":"array","maxItems":8,"items":{"type":"object","required":["callId","tool","arguments","result"],"properties":{"callId":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"string"},"result":{"type":"string"}}}},
                "weights":{"type":"object","required":["time","inference","compute"],"properties":{"time":{"type":"integer"},"inference":{"type":"integer"},"compute":{"type":"integer"}}},"minGain":{"type":"integer","minimum":0,"maximum":100},
                "feedback":{"type":"object","required":["decisionId","realizedGain","missedEvidence"],"properties":{"decisionId":{"type":"string"},"realizedGain":{"type":"integer","minimum":0,"maximum":100},"missedEvidence":{"type":"integer","minimum":0}}},
                "comparison":{"type":"object","description":"Evaluator: decisionId, heldOutChange, criticalPaths, relevantPaths and plain, package, strongerPlain arms with model, shared controlsDigest, firstUsefulEditMs and independentlyAccepted."}
            }),
            &["pattern"],
            json!({"anyOf":[{"type":"string"},{"type":"object"}]}),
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
    vec![
        tool(
            "list-available-agents",
            "List registered Scarlett agents and their default output shapes for discovery only. Stored workflows cannot invoke agents.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"agents":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"outputShape":{"type":"string"}},"required":["id","outputShape"],"additionalProperties":false}}},"required":["agents"],"additionalProperties":false}),
        ),
        tool(
            "list-available-classifiers",
            "List configured Scarlett classifiers for discovery only. Stored workflows cannot invoke classifiers.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"classifiers":{"type":"array","items":{"type":"object"}}},"required":["classifiers"]}),
        ),
        tool(
            "list-available-tools",
            "List registered Scarlett tools and their input and output schemas for discovery only. Stored workflows cannot invoke tools.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"tools":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputSchema":{},"outputSchema":{}},"required":["id"],"additionalProperties":false}}},"required":["tools"],"additionalProperties":false}),
        ),
        tool(
            "list-available-workflows",
            "List registered Scarlett workflows and their input and output schemas for discovery only. Stored workflows cannot invoke other workflows.",
            json!({}),
            &[],
            json!({"type":"object","properties":{"workflows":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputSchema":{},"outputSchema":{}},"required":["id"],"additionalProperties":false}}},"required":["workflows"],"additionalProperties":false}),
        ),
        tool(
            "save-workflow",
            "Save one complete Dynamic Workflow with top-level mapping, sleep, sleepUntil, or parallel entries. Parallel steps must be sleep or sleepUntil timers. Only a response with ok=true and the requested id confirms persistence.",
            super::super::builder::planning::definition_properties(),
            &["id", "inputSchema", "outputSchema", "graph"],
            json!({"type":"object","properties":{"ok":{"type":"boolean"},"id":{"type":"string"}}}),
        ),
    ]
}

#[test]
fn code_prompt_preserves_role_environment_and_current_date() {
    let before = chrono::Utc::now().date_naive();
    let agents = registry();
    let after = chrono::Utc::now().date_naive();
    let prompt = agents["agents"]["code-agent"]["instructions"].as_str().unwrap();
    assert!(prompt.starts_with("You are Scarlett Code, an interactive CLI coding agent"));
    assert!(prompt.contains("Working directory: (no workspace attached)"));
    assert!([before, after].iter().any(|date| prompt.contains(&format!("Date: {date}"))));
}

pub(super) fn registry() -> Value {
    let mut agents = Map::new();
    let mut tools = Map::new();
    let builder_instructions = format!(
        "# Persisted workflow authoring contract\n\n{}\n\nIf the request cannot be represented, explain why and ask for a supported revision without saving. Otherwise call save-workflow exactly once with the complete definition. Do not claim success unless the response confirms ok=true and the requested id.",
        super::super::builder::planning::SCARLETT_WORKFLOW_CONTRACT
    );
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
            builder_instructions.as_str(),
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
    let (input, output) = super::document_tool::schema();
    let id = super::document_tool::ID;
    let document_tool = tool(
        id,
        "Split a UTF-8 plain-text or JSON document into bounded text chunks. JSON object keys and scalar values become searchable text. Chunk size counts UTF-16 code units.",
        input,
        &["content", "mediaType", "maxChunkChars"],
        output,
    );
    tools.insert(id.to_owned(), document_tool.clone());
    registry_tools.insert(id.to_owned(), document_tool);
    let script_tool = tool(
        super::script_tool::ID,
        "Run bounded JavaScript with access to the document chunking tool.",
        json!({"script":{"type":"string","maxLength":32768}}),
        &["script"],
        json!({"type":"object","properties":{"result":{}},"required":["result"]}),
    );
    tools.insert(super::script_tool::ID.to_owned(), script_tool.clone());
    registry_tools.insert(super::script_tool::ID.to_owned(), script_tool);
    for (id, description) in [
        ("query-vectors", "Query a project vector index using an embedding."),
        ("retrieve-graph", "Retrieve linked project vectors from nearest matching seeds."),
    ] {
        let definition = tool(id, description, json!({"indexName":{"type":"string"},"queryVector":{"type":"array","items":{"type":"number"}},"topK":{"type":"integer"},"filter":{"type":"object"},"graph":{"type":"object"}}), &["indexName", "queryVector"], json!({"type":"array"}));
        tools.insert(id.to_owned(), definition.clone());
        registry_tools.insert(id.to_owned(), definition);
    }
    json!({
        "agents":agents, "agentDetails":agents, "partialAgents":agents,
        "tools":registry_tools, "toolDetails":tools,
        "memoryResolution":{"workflow-builder":"none","code-agent":"threw"}
    })
}
