use super::*;

#[tokio::test]
async fn competing_thread_lease_rejects_generation_before_creating_memory() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let project = crate::units::contract::agent_api::stored_scope::test_support::PROJECT;
    sqlx::query(r#"INSERT INTO public.scarlett_agent_thread_leases
        (org_id,project_id,agent_id,resource_id,thread_id,owner,run_id,fence,expires_at,abort_requested)
        VALUES ('local',$1,'stored-native-agent','resource','new-thread',$2,'other-run',1,now()+interval '1 minute',false)"#)
        .bind(project).bind(uuid::Uuid::new_v4()).execute(&pool).await?;
    let (status, body) = generate(&router, "stored-native-agent", json!({
        "memory":{"thread":"new-thread","resource":"resource"}, "messages":"Hello"
    })).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let threads: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_threads WHERE id='new-thread'")
        .fetch_one(&pool).await?;
    assert_eq!(threads, 0);
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn message_forms_preserve_provider_roles_and_text() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let examples = [
        (json!("single prompt"), vec![("user", "single prompt")]),
        (json!(["first prompt", "second prompt"]), vec![("user", "first prompt"), ("user", "second prompt")]),
        (json!([{"role":"user","content":"question"},{"role":"assistant","content":"earlier answer"},{"role":"user","content":"follow up"}]), vec![("user", "question"), ("assistant", "earlier answer"), ("user", "follow up")]),
        (json!([{"id":"ui-string","role":"user","content":"UI string"}]), vec![("user", "UI string")]),
        (json!([{"id":"ui-content","role":"user","content":[{"type":"text","text":"part one"},{"type":"text","text":"part two"}]}]), vec![("user", "part one"), ("user", "part two")]),
    ];
    for (messages, expected) in examples {
        let before = provider.requests().len();
        let (status, result) = generate(&router, "stored-native-agent", json!({"messages":messages})).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["text"], ANSWER);
        let requests = provider.requests();
        let actual = provider_text(&requests[before]);
        let expected: Vec<_> = expected.into_iter().map(|(role, text)| (role.to_owned(), text.to_owned())).collect();
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[tokio::test]
async fn context_reaches_provider_before_current_message() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for (context, expected) in [
        (json!("earlier"), vec!["earlier", "question"]),
        (json!(["first", "second"]), vec!["first", "second", "question"]),
    ] {
        let before = provider.requests().len();
        let (status, result) = generate(&router, "stored-native-agent", json!({"messages":"question","context":context})).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        let requests = provider.requests();
        let actual = provider_text(&requests[before]);
        let expected: Vec<_> = expected.into_iter().map(|text| ("user".to_owned(), text.to_owned())).collect();
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[tokio::test]
async fn context_without_messages_reaches_provider() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, result) = send(&router, Method::POST, "/api/agents/stored-native-agent/generate", Some(json!({"context":[{"role":"user","content":"context prompt"}]}))).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["text"], ANSWER);
    assert_eq!(provider_text(&provider.requests()[0]), vec![("user".to_owned(), "context prompt".to_owned())]);
    Ok(())
}

fn provider_text(body: &Value) -> Vec<(String, String)> {
    body["input"].as_array().into_iter().flatten()
        .filter(|item| item["role"] != "system" && item["role"] != "developer")
        .flat_map(|item| {
            let content = &item["content"];
            content.as_str().into_iter().chain(
                content.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()),
            ).filter_map(|text| Some((item["role"].as_str()?.to_owned(), text.to_owned())))
        }).collect()
}

pub(super) async fn streaming_provider() -> Result<Loopback, Box<dyn Error>> {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new().route("/v1/responses", post(
        |State(captured): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
            captured.lock().unwrap().push(body);
            let item = json!({"type":"message","id":"msg-input","role":"assistant","content":[{"type":"output_text","text":ANSWER}]});
            let events = [
                json!({"type":"response.output_item.added","item":{"type":"message","id":"msg-input","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","item_id":"msg-input","output_index":0,"content_index":0,"delta":ANSWER}),
                json!({"type":"response.output_item.done","item":item}),
                json!({"type":"response.completed","response":{"id":"response-input","status":"completed","output":[item],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}}}),
            ];
            let body = events.iter().map(|event| format!("data: {event}\n\n")).collect::<String>();
            ([(header::CONTENT_TYPE,"text/event-stream")], body)
        }
    )).with_state(captured.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok(Loopback { base, captured, server })
}

pub(super) async fn stream_events(router: &Router, route: &str, input: Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let response = send_raw(router, Method::POST, route, Some(input)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = tokio::time::timeout(Duration::from_secs(5), axum::body::to_bytes(response.into_body(), 262_144)).await??;
    Ok(std::str::from_utf8(&bytes)?.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]").map(serde_json::from_str).collect::<Result<_, _>>()?)
}

#[tokio::test]
async fn idle_stream_finishes_one_turn_and_preserves_metadata_message_and_run_identity() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let events = stream_events(&router, "/api/agents/stored-native-agent/stream-until-idle", json!({
        "runId":"caller-selected-run", "messages":[
            {"role":"user","metadata":{"source":{"labels":["composer", null]}},"parts":[{"type":"text","text":"First"}]},
            {"role":"assistant","metadata":{"nested":{"value":3}},"parts":[{"type":"text","text":"Earlier"}]},
            {"role":"user","metadata":null,"parts":[{"type":"text","text":"Null"}]},
            {"role":"user","parts":[{"type":"text","text":"Metadata prompt"}]}
        ]
    })).await?;
    assert!(events.iter().all(|event| event["runId"] == "caller-selected-run"), "{events:?}");
    assert_eq!(events.iter().filter(|event| event["type"] == "finish").count(), 1);
    assert_eq!(events.last().and_then(|event| event["type"].as_str()), Some("finish"));
    let text: String = events.iter().filter(|event| event["type"] == "text-delta").filter_map(|event| event["payload"]["text"].as_str()).collect();
    assert_eq!(text, ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(provider_text(&requests[0]), vec![("user".to_owned(), "First".to_owned()), ("assistant".to_owned(), "Earlier".to_owned()), ("user".to_owned(), "Null".to_owned()), ("user".to_owned(), "Metadata prompt".to_owned())]);
    let finish = events.last().ok_or("missing finish")?;
    let messages = finish.pointer("/payload/messages/user").and_then(Value::as_array).ok_or("missing input messages")?;
    assert_eq!(messages[0].get("metadata"), Some(&json!({"source":{"labels":["composer", null]}})));
    assert_eq!(messages[1].get("metadata"), Some(&json!({"nested":{"value":3}})));
    assert_eq!(messages[2].get("metadata"), Some(&Value::Null));
    assert_eq!(messages[3].get("metadata"), None);
    Ok(())
}

#[tokio::test]
async fn memory_stream_preserves_input_metadata() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let events = stream_events(&router, "/api/agents/stored-native-agent/stream", json!({
        "memory":{"thread":"metadata-thread","resource":"metadata-resource"},
        "messages":[
            {"role":"user","content":"First","metadata":{"nested":{"items":[1,null]}}},
            {"role":"assistant","content":"Earlier","metadata":{"source":"assistant"}},
            {"role":"user","content":"Null","metadata":null},
            {"role":"user","content":"Absent"}
        ]
    })).await?;
    let finish = events.last().ok_or("missing finish")?;
    let messages = finish.pointer("/payload/messages/user").and_then(Value::as_array).ok_or("missing input messages")?;
    assert_eq!(messages[0].get("metadata"), Some(&json!({"nested":{"items":[1,null]}})));
    assert_eq!(messages[1].get("metadata"), Some(&json!({"source":"assistant"})));
    assert_eq!(messages[2].get("metadata"), Some(&Value::Null));
    assert_eq!(messages[3].get("metadata"), None);
    Ok(())
}

#[tokio::test]
async fn memory_persists_external_files_with_scalar_metadata() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, result) = generate(&router, "stored-native-agent", json!({
        "memory":{"thread":"file-thread","resource":"file-resource"},
        "messages":[{"role":"user","metadata":"caller metadata","content":[
            {"type":"text","text":"Review this document"},
            {"type":"file","mediaType":"application/pdf","url":"https://example.com/document.pdf"}
        ]}]
    })).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    let content: Value = sqlx::query_scalar(
        "SELECT content::jsonb FROM scarlett_messages WHERE thread_id=$1 AND org_id=$2 AND project_id=$3 AND role='user'"
    )
    .bind("file-thread")
    .bind("local")
    .bind(crate::units::contract::agent_api::stored_scope::test_support::PROJECT)
    .fetch_one(&pool).await?;
    assert_eq!(content["metadata"], "caller metadata");
    assert_eq!(content["parts"][1]["data"], "https://example.com/document.pdf");
    assert_eq!(content["scarlett"]["unavailableAttachments"], json!(["https://example.com/document.pdf"]));
    Ok(())
}

#[tokio::test]
async fn stream_version_override_selects_the_requested_stored_configuration() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id) VALUES ('ver-stream-selected','stored-native-agent',2,'Selected agent','Use the selected revision',$1,now(),'local',$2)"#)
        .bind(json!({"provider":"openai","name":PUBLIC_MODEL}))
        .bind(crate::units::contract::agent_api::stored_scope::test_support::PROJECT)
        .execute(&pool).await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let events = stream_events(&router, "/api/agents/stored-native-agent/stream", json!({"messages":"Select revision", "versions":{"agents":{"stored-native-agent":{"versionId":"ver-stream-selected"}}}})).await?;
    assert!(events.iter().any(|event| event["type"] == "finish"), "{events:?}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], PUBLIC_MODEL);
    assert!(requests[0].to_string().contains("Use the selected revision"));
    assert!(!requests[0].to_string().contains(INSTRUCTIONS));
    Ok(())
}

#[tokio::test]
async fn stop_predicate_controls_tool_round_continuation() -> Result<(), Box<dyn Error>> {
    use super::super::hooks::StopWhen;
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let tools = json!({(LIST_TOOL):{"id":LIST_TOOL,"description":"List agents","inputSchema":"{\"type\":\"object\",\"properties\":{}}"}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'").bind(tools).execute(&pool).await?;
    let provider = Loopback::start().await?;
    for should_stop in [true, false] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let captured = seen.clone();
        let hook = StopWhen(Arc::new(move |steps| {
            captured.lock().unwrap().push(steps);
            Box::pin(async move { tokio::task::yield_now().await; should_stop })
        }));
        let hooked = provider.router(router.clone().layer(Extension(hook)));
        let before = provider.requests().len();
        let events = stream_events(&hooked, "/api/agents/stored-native-agent/stream", json!({"messages":REQUEST_TOOL,"activeTools":[LIST_TOOL]})).await?;
        assert_eq!(events.last().ok_or("missing finish")?["type"], "finish");
        assert_eq!(provider.requests().len() - before, if should_stop { 1 } else { 2 });
        let observed = seen.lock().map_err(|_| "predicate lock")?;
        assert_eq!(observed.len(), if should_stop { 1 } else { 2 });
        assert_eq!(observed[0].len(), 1);
        if !should_stop {
            assert!(events.iter().any(|event| event["type"] == "text-delta" && event["payload"]["text"] == ANSWER));
        }
    }
    Ok(())
}

#[tokio::test]
async fn suspension_hook_receives_the_persisted_approval() -> Result<(), Box<dyn Error>> {
    use super::super::hooks::OnSuspended;
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let tools = json!({(LIST_TOOL):{"id":LIST_TOOL,"description":"List agents","inputSchema":"{\"type\":\"object\",\"properties\":{}}"}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'").bind(tools).execute(&pool).await?;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let observed = captured.clone();
    let hook = OnSuspended(Arc::new(move |run, payload| observed.lock().unwrap().push((run.to_owned(), payload.clone()))));
    let provider = Loopback::start().await?;
    let router = provider.router(router.layer(Extension(hook)));
    let run = format!("suspend-hook-{}", uuid::Uuid::new_v4());
    let events = stream_events(&router, "/api/agents/stored-native-agent/stream", json!({"messages":REQUEST_TOOL,"runId":run,"requireToolApproval":true,"activeTools":[LIST_TOOL]})).await?;
    assert_eq!(events.last().ok_or("missing finish")?["payload"]["finishReason"], "suspended");
    let observed = captured.lock().map_err(|_| "suspension lock")?;
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].0, run);
    assert_eq!(observed[0].1["suspendPayload"]["requireToolApproval"]["toolName"], LIST_TOOL);
    Ok(())
}

#[tokio::test]
async fn streaming_approval_checkpoints_policy_and_pending_call_before_dispatch() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let tools = json!({(LIST_TOOL):{"id":LIST_TOOL,"description":"List agents","inputSchema":"{\"type\":\"object\",\"properties\":{}}"},"list-available-workflows":{"id":"list-available-workflows","description":"List workflows","inputSchema":"{\"type\":\"object\",\"properties\":{}}"}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'").bind(tools).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("stream-approval-{}", uuid::Uuid::new_v4());
    let messages = json!([{"role":"user","content":REQUEST_TOOL,"metadata":{"nested":{"source":[1,null]}}}]);
    let events = stream_events(&router, "/api/agents/stored-native-agent/stream", json!({"messages":messages,"runId":run_id,"requireToolApproval":true,"activeTools":[LIST_TOOL,"list-available-workflows"],"requestContext":{"region":"west","scarlett__authToken":"synthetic-secret"}})).await?;
    assert!(events.iter().any(|event| event["type"] == "tool-call-approval"), "{events:?}");
    assert!(events.iter().all(|event| event["type"] != "tool-result"), "{events:?}");
    assert_eq!(events.last().and_then(|event| event.pointer("/payload/finishReason")), Some(&json!("suspended")));
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let names: Vec<_> = requests[0]["tools"].as_array().ok_or("missing tools")?.iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert!(names.contains(&LIST_TOOL) && names.contains(&"list-available-workflows"), "{names:?}");
    let snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM scarlett_workflow_snapshot WHERE run_id=$1 AND workflow_name=$2 AND snapshot->>'agentId'='stored-native-agent'")
        .bind(&run_id).bind(super::super::approval::WORKFLOW).fetch_one(&pool).await?;
    assert_eq!(snapshot["input"]["messages"], messages);
    assert_eq!(snapshot["input"]["requestContext"], json!({"region":"west","scarlett__scopes":[]}));
    assert!(!snapshot.to_string().contains("synthetic-secret"));
    assert_eq!(snapshot["input"]["requireToolApproval"], true);
    assert_eq!(snapshot["input"]["activeTools"], json!([LIST_TOOL,"list-available-workflows"]));
    assert_eq!(snapshot["calls"][0]["toolCallId"], "call_fixture");
    assert_eq!(snapshot["calls"][0]["toolName"], LIST_TOOL);
    Ok(())
}

#[tokio::test]
async fn resumed_stream_validates_and_projects_the_original_schema() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let tools = json!({(LIST_TOOL):{"id":LIST_TOOL,"description":"List agents","inputSchema":"{\"type\":\"object\",\"properties\":{}}"}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native'")
        .bind(tools).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for (kind, valid) in [("boolean", true), ("integer", false)] {
        let schema = json!({"type":"object","properties":{"ok":{"type":kind}},"required":["ok"],"additionalProperties":false});
        let run = format!("structured-approval-{kind}-{}", uuid::Uuid::new_v4());
        let initial = stream_events(&router, "/api/agents/stored-native-agent/stream", json!({
            "runId":run,"messages":REQUEST_TOOL,"requireToolApproval":true,"structuredOutput":{"schema":schema}
        })).await?;
        let call = initial.iter().find(|event| event["type"] == "tool-call-approval")
            .ok_or("missing pending call")?;
        let events = stream_events(&router, "/api/agents/stored-native-agent/approve-tool-call", json!({
            "runId":run,"toolCallId":call["payload"]["toolCallId"],"approvalBinding":call["payload"]["approvalBinding"]
        })).await?;
        let requests = provider.requests();
        let continuation = requests.last().ok_or("missing continuation request")?;
        assert_eq!(continuation.pointer("/text/format/schema"), Some(&schema));
        assert!(continuation["input"].as_array().ok_or("missing continuation input")?.iter()
            .any(|item| item["type"] == "function_call_output" && item["call_id"] == "call_fixture"));
        assert_eq!(events.iter().any(|event| event["type"] == "object" && event["payload"]["object"] == json!({"ok":true})), valid, "{events:?}");
        assert_eq!(events.iter().any(|event| event["type"] == "error" && event["payload"]["error"]["message"] == "Structured output does not match the requested schema"), !valid, "{events:?}");
    }
    assert_eq!(provider.requests().len(), 4);
    Ok(())
}

#[tokio::test]
async fn global_approval_policy_survives_a_reloaded_checkpoint() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let tool = json!({"id":LIST_TOOL,"description":"List agents","inputSchema":"{\"type\":\"object\",\"properties\":{}}"});
    sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1, "defaultOptions"=$2 WHERE id='ver-stored-native'"#)
        .bind(json!({(LIST_TOOL):tool})).bind(json!({"requireToolApproval":true})).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("global-approval-{}", uuid::Uuid::new_v4());
    let (status, suspended) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_TOOL,"runId":run_id})).await?;
    assert_eq!(status, StatusCode::OK, "{suspended}");
    assert_eq!(suspended["finishReason"], "suspended");
    let snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM scarlett_workflow_snapshot WHERE run_id=$1 AND workflow_name=$2 AND snapshot->>'agentId'='stored-native-agent'")
        .bind(&run_id).bind(super::super::approval::WORKFLOW).fetch_one(&pool).await?;
    assert_eq!(snapshot["protected"], json!([LIST_TOOL]));
    assert_eq!(snapshot["calls"][0]["requiresApproval"], true);
    assert_eq!(snapshot["calls"][0]["toolCallId"], "call_fixture");
    let (status, result) = send(&router, Method::POST, "/api/agents/stored-native-agent/decline-tool-call-generate", Some(super::approval_batch_tests::decision(&run_id, &suspended))).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let output = requests[1]["input"].as_array().and_then(|items| items.iter().find(|item| item["type"] == "function_call_output")).ok_or("missing declined tool output")?;
    let output: Value = serde_json::from_str(output["output"].as_str().ok_or("missing output text")?)?;
    assert_eq!(output["error"], "Tool call was not approved by the user");
    Ok(())
}
