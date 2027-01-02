use super::*;
use uuid::Uuid;

const KIT: &str = "agents-kit";

async fn seed_kit(router: &Router) -> TestResult<Value> {
    let (status, body) = send(
        router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":KIT,
            "name":"Kit",
            "description":"Writes release notes",
            "instructions":"Write release notes",
            "metadata":{"team":"release"},
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "modelList":[
                {"id":"primary","provider":"openai","modelId":"gpt-4o-mini","enabled":true,"maxRetries":0},
                {"id":"backup","provider":"anthropic","modelId":"claude-3-5-haiku","enabled":true,"maxRetries":1}
            ],
            "tools":{"list-available-workflows":{"description":"Finds workflows"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

fn serialized_kit(active: &Value) -> Value {
    let schema = &super::super::registry()["tools"]["list-available-workflows"];
    json!({
        "name":"Kit",
        "description":"Writes release notes",
        "instructions":"Write release notes",
        "metadata":{"team":"release"},
        "tools":{"list-available-workflows":{
            "id":"list-available-workflows",
            "description":"Finds workflows",
            "inputSchema":schema["inputSchema"],
            "outputSchema":schema["outputSchema"],
            "requireApproval":false
        }},
        "agents":{},
        "workflows":{},
        "skills":[],
        "workspaceTools":[],
        "browserTools":[],
        "hasBrowser":false,
        "inputProcessors":[],
        "outputProcessors":[],
        "supportsMemory":false,
        "defaultOptions":{},
        "defaultGenerateOptionsLegacy":{},
        "defaultStreamOptionsLegacy":{},
        "modelList":[
            {"id":"primary","enabled":true,"maxRetries":0,
             "model":{"provider":"openai","modelId":"gpt-4o-mini","modelVersion":"v2"}},
            {"id":"backup","enabled":true,"maxRetries":1,
             "model":{"provider":"anthropic","modelId":"claude-3-5-haiku","modelVersion":"v2"}}
        ],
        "modelListEditable":true,
        "modelVersion":"v2",
        "provider":"openai",
        "modelId":"gpt-4o-mini",
        "source":"stored",
        "status":"published",
        "activeVersionId":active,
        "hasDraft":false,
        "editor":{"instructions":true,"tools":{"description":true},"model":true}
    })
}

#[tokio::test]
async fn full_list_and_detail_return_the_serialized_agent() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    let created = seed_kit(&router).await?;
    let mut expected = serialized_kit(&created["activeVersionId"]);
    let path = format!("/api/agents/{KIT}");
    let (status, detail) = send(&router, Method::GET, &path, None).await?;
    assert_eq!((status, &detail), (StatusCode::OK, &expected));
    expected["id"] = json!(KIT);
    let (status, list) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!((status, &list[KIT]), (StatusCode::OK, &expected));

    let (status, changed) = send(
        &router,
        Method::PATCH,
        &format!("/api/stored/agents/{KIT}"),
        Some(json!({"name":"Kit draft"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let (_, list) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(list[KIT]["name"], "Kit draft");
    assert_eq!(list[KIT]["hasDraft"], true);
    let (_, detail) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(detail["name"], "Kit");
    let (_, draft) = send(&router, Method::GET, &format!("{path}?status=draft"), None).await?;
    assert_eq!(draft["name"], "Kit draft");
    Ok(())
}

#[tokio::test]
async fn lists_keep_code_agents_when_stored_reads_fail() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    seed_kit(&router).await?;
    sqlx::query("ALTER TABLE scarlett_agent_model_selections RENAME TO hidden_selections")
        .execute(&fx.pool)
        .await?;
    let (status, list) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list[KIT]["modelId"], "gpt-4o-mini");
    sqlx::query("ALTER TABLE scarlett_agents RENAME TO hidden_agents")
        .execute(&fx.pool)
        .await?;
    for path in ["/api/agents", "/api/agents?partial=true", LIGHT_PATH] {
        let (status, list) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {list}");
        let mut ids = list
            .as_object()
            .ok_or("list must be an object")?
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, ["code-agent", "workflow-builder"], "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn one_unreadable_agent_does_not_hide_the_others() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    seed_kit(&router).await?;
    create(&router, "agents-broken", "Broken", true).await?;
    sqlx::query(
        r#"UPDATE scarlett_agent_versions SET skills='{"x":{"pin":"y"}}'::jsonb
           WHERE "agentId"='agents-broken'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query("ALTER TABLE scarlett_skill_versions RENAME TO hidden_skill_versions")
        .execute(&fx.pool)
        .await?;
    let (status, list) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list[KIT]["name"], "Kit");
    assert_eq!(list["code-agent"]["id"], "code-agent");
    assert!(list.get("agents-broken").is_none());
    Ok(())
}

#[tokio::test]
async fn providers_return_catalog_metadata() -> TestResult {
    let fx = fixture().await?;
    let (status, body) = send(&router(&fx), Method::GET, "/api/agents/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    if matches!(
        std::env::var("AUTO_BLOCK_EXTERNAL_PROVIDERS").as_deref(),
        Ok("true" | "1")
    ) {
        assert_eq!(body, json!({"providers":[]}));
        return Ok(());
    }
    let mut openai = body["providers"]
        .as_array()
        .and_then(|providers| providers.iter().find(|provider| provider["id"] == "openai"))
        .cloned()
        .ok_or("openai missing")?;
    let entry = openai.as_object_mut().ok_or("provider must be an object")?;
    assert!(
        entry
            .remove("connected")
            .is_some_and(|value| value.is_boolean())
    );
    assert!(entry.remove("models").is_some_and(|value| value.is_array()));
    assert!(
        entry
            .remove("modelReleaseDates")
            .is_some_and(|value| value.is_object())
    );
    assert_eq!(
        openai,
        json!({
            "id":"openai","name":"OpenAI","label":"OpenAI","description":"",
            "envVar":"OPENAI_API_KEY",
            "docUrl":"https://platform.openai.com/docs/models"
        })
    );
    Ok(())
}

#[tokio::test]
async fn clone_returns_the_new_stored_agent() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    seed_kit(&router).await?;
    let (status, mut body) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{KIT}/clone"),
        Some(json!({"newId":"kit-copy","newName":"Kit copy","metadata":{"copy":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let record = body.as_object_mut().ok_or("clone must be an object")?;
    assert_eq!(record["activeVersionId"], record["resolvedVersionId"]);
    for generated in [
        "createdAt",
        "updatedAt",
        "activeVersionId",
        "resolvedVersionId",
    ] {
        assert!(
            record
                .remove(generated)
                .is_some_and(|value| value.is_string()),
            "{generated}"
        );
    }
    assert_eq!(
        body,
        json!({
            "id":"kit-copy",
            "name":"Kit copy",
            "description":"Writes release notes",
            "instructions":"Write release notes",
            "metadata":{"copy":true},
            "status":"published",
            "visibility":"private",
            "authorId":crate::units::request_auth::LOCAL_USER_ID,
            "favoriteCount":0,
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "modelList":[
                {"id":"primary","provider":"openai","modelId":"gpt-4o-mini","modelVersion":"v2",
                 "enabled":true,"maxRetries":0},
                {"id":"backup","provider":"anthropic","modelId":"claude-3-5-haiku",
                 "modelVersion":"v2","enabled":true,"maxRetries":1}
            ],
            "tools":{"list-available-workflows":{}},
            "skillsFormat":null
        })
    );
    let (status, conflict) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{KIT}/clone"),
        Some(json!({"newId":"kit-copy"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (status, builtin) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/clone",
        Some(json!({"newId":"code-copy"})),
    )
    .await?;
    assert_eq!(
        (status, builtin),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Agent configuration cannot be cloned"})
        )
    );
    let (status, missing) = send(
        &router,
        Method::POST,
        "/api/agents/absent/clone",
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        (status, missing),
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Agent with id absent not found"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn stored_agent_tools_are_described_and_executed() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    let created = seed_kit(&router).await?;
    let tool = format!("/api/agents/{KIT}/tools/list-available-workflows");
    let (status, body) = send(&router, Method::GET, &tool, None).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            serialized_kit(&created["activeVersionId"])["tools"]["list-available-workflows"].take()
        )
    );
    let (status, body) = send(
        &router,
        Method::POST,
        &format!("{tool}/execute"),
        Some(json!({"data":{}})),
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({"workflows":[
                {"id":"code-agent-input-processor"},
                {"id":"code-agent-output-processor"}
            ]})
        )
    );
    let (status, body) = send(
        &router,
        Method::POST,
        &format!("{tool}/execute"),
        Some(json!({"data":{},"padding":"x".repeat(1_100_000)})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    for path in ["run-workflow", "nope"] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/agents/{KIT}/tools/{path}/execute"),
            Some(json!({"data":{}})),
        )
        .await?;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, json!({"error":"Tool not found"}))
        );
    }
    Ok(())
}

#[tokio::test]
async fn model_changes_answer_literally_and_survive_a_restart() -> TestResult {
    let fx = fixture().await?;
    let first = router(&fx);
    seed_kit(&first).await?;
    let detail = format!("/api/agents/{KIT}");
    for (path, body, message) in [
        (
            "model",
            Some(json!({"provider":"openai","modelId":"gpt-4.1"})),
            "Agent model updated",
        ),
        (
            "models/reorder",
            Some(json!({"reorderedModelIds":["backup","primary"]})),
            "Model list reordered",
        ),
        (
            "models/backup",
            Some(json!({"enabled":false,"maxRetries":4})),
            "Model updated in model list",
        ),
    ] {
        let (status, answer) =
            send(&first, Method::POST, &format!("{detail}/{path}"), body).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::OK, json!({"message":message}))
        );
    }
    let restarted = router(&fx);
    let (_, agent) = send(&restarted, Method::GET, &detail, None).await?;
    assert_eq!(
        agent["modelList"],
        json!([
            {"id":"backup","enabled":false,"maxRetries":4,
             "model":{"provider":"anthropic","modelId":"claude-3-5-haiku","modelVersion":"v2"}},
            {"id":"primary","enabled":true,"maxRetries":0,
             "model":{"provider":"openai","modelId":"gpt-4o-mini","modelVersion":"v2"}}
        ])
    );
    let (status, answer) = send(
        &restarted,
        Method::POST,
        &format!("{detail}/model/reset"),
        None,
    )
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::OK,
            json!({"message":"Agent model reset to original"})
        )
    );
    let (_, agent) = send(&router(&fx), Method::GET, &detail, None).await?;
    assert_eq!(agent["modelList"][0]["id"], "primary");
    assert_eq!(agent["modelId"], "gpt-4o-mini");
    Ok(())
}

fn operations() -> Vec<(Method, String, Option<Value>)> {
    let agent = format!("/api/agents/{KIT}");
    vec![
        (Method::GET, agent.clone(), None),
        (Method::POST, format!("{agent}/clone"), Some(json!({}))),
        (
            Method::POST,
            format!("{agent}/tools/list-available-workflows/execute"),
            Some(json!({"data":{}})),
        ),
        (
            Method::POST,
            format!("{agent}/model"),
            Some(json!({"provider":"openai","modelId":"gpt-4.1"})),
        ),
        (Method::POST, format!("{agent}/model/reset"), None),
        (
            Method::POST,
            format!("{agent}/models/reorder"),
            Some(json!({"reorderedModelIds":["backup","primary"]})),
        ),
        (
            Method::POST,
            format!("{agent}/models/backup"),
            Some(json!({"enabled":false})),
        ),
        (
            Method::POST,
            format!("{agent}/instructions/enhance"),
            Some(json!({"instructions":"a","comment":"b"})),
        ),
        (
            Method::GET,
            format!("{agent}/tools/list-available-workflows"),
            None,
        ),
        (
            Method::GET,
            format!("{agent}/plans/file?path=.artifacts/plans/a.md"),
            None,
        ),
        (Method::GET, format!("{agent}/skills/any"), None),
    ]
}

#[tokio::test]
async fn agents_of_another_project_or_organization_are_invisible() -> TestResult {
    let fx = fixture().await?;
    let own = router(&fx);
    seed_kit(&own).await?;
    let user = crate::units::request_auth::LOCAL_USER_ID;
    let detail = format!("/api/agents/{KIT}");
    let (_, before) = send(&own, Method::GET, &detail, None).await?;
    let other_project = Uuid::from_u128(7);
    let other_org_project = Uuid::from_u128(8);
    for (project, org) in [(other_project, test_support::ORG), (other_org_project, "another-org")] {
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, $2, 'local', 'Other fixture', now(), now())")
            .bind(project)
            .bind(org)
            .execute(&fx.pool)
            .await?;
    }
    for scope in [
        StoredScope::new(test_support::ORG, other_project, user),
        StoredScope::new("another-org", other_org_project, user),
    ] {
        let other = router_as(&fx, scope);
        for (method, path, body) in operations() {
            let (status, answer) = send(&other, method, &path, body).await?;
            assert_eq!(
                (status, answer),
                (
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Agent with id {KIT} not found")})
                ),
                "{path}"
            );
        }
        for path in ["/api/agents", LIGHT_PATH] {
            let (status, list) = send(&other, Method::GET, path, None).await?;
            assert_eq!(status, StatusCode::OK, "{list}");
            assert!(list.get(KIT).is_none(), "{path}");
        }
        let (status, _) = send(
            &own,
            Method::POST,
            "/api/agents/code-agent/model",
            Some(json!({"provider":"openai","modelId":"gpt-4.1"})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let (_, code) = send(&other, Method::GET, "/api/agents/code-agent", None).await?;
        assert_ne!(code["modelId"], "gpt-4.1");
    }
    let (_, after) = send(&own, Method::GET, &detail, None).await?;
    assert_eq!(after, before);
    let (_, code) = send(&router(&fx), Method::GET, "/api/agents/code-agent", None).await?;
    assert_eq!(code["modelId"], "gpt-4.1");
    Ok(())
}

#[tokio::test]
async fn every_project_operation_requires_a_selected_project() -> TestResult {
    let fx = fixture().await?;
    seed_kit(&router(&fx)).await?;
    let unscoped = unscoped_router(&fx);
    for (method, path, body) in operations().into_iter().chain([
        (Method::GET, "/api/agents".to_owned(), None),
        (Method::GET, LIGHT_PATH.to_owned(), None),
        (Method::GET, "/api/agents/providers".to_owned(), None),
    ]) {
        let (status, answer) = send_with_project(&unscoped, method, &path, body, None).await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"})
            ),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn invalid_requests_name_the_field() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    seed_kit(&router).await?;
    for (path, body, field, message) in [
        (
            "models/primary",
            json!({"maxRetries":"3"}),
            "maxRetries",
            "Invalid input: expected number, received string",
        ),
        (
            "models/reorder",
            json!({}),
            "reorderedModelIds",
            "Invalid input: expected array, received undefined",
        ),
        (
            "model",
            json!({"provider":"openai"}),
            "modelId",
            "Invalid input: expected string, received undefined",
        ),
        (
            "clone",
            json!({"newName":3}),
            "newName",
            "Invalid input: expected string, received number",
        ),
        (
            "instructions/enhance",
            json!({"instructions":"a"}),
            "comment",
            "Invalid input: expected string, received undefined",
        ),
        (
            "tools/list-available-workflows/execute",
            json!({}),
            "data",
            "data is required",
        ),
    ] {
        let (status, answer) = send(
            &router,
            Method::POST,
            &format!("/api/agents/{KIT}/{path}"),
            Some(body),
        )
        .await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]})
            ),
            "{path}"
        );
    }
    for (query, field) in [
        ("?status=archived", "status"),
        ("/plans/file", "path"),
        ("/plans/file?path=a.md&status=archived", "status"),
    ] {
        let (status, answer) = send(
            &router,
            Method::GET,
            &format!("/api/agents/{KIT}{query}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"], "Invalid query parameters");
        assert_eq!(answer["issues"][0]["field"], field);
    }
    Ok(())
}

#[tokio::test]
async fn request_bodies_over_the_limit_are_refused() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    seed_kit(&router).await?;
    let (_, before) = send(&router, Method::GET, &format!("/api/agents/{KIT}"), None).await?;
    for path in [
        "clone",
        "model",
        "models/reorder",
        "models/primary",
        "instructions/enhance",
        "tools/list-available-workflows/execute",
    ] {
        let (status, answer) = send(
            &router,
            Method::POST,
            &format!("/api/agents/{KIT}/{path}"),
            Some(json!({"padding":"x".repeat(4_718_592)})),
        )
        .await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"})
            ),
            "{path}"
        );
    }
    let (_, after) = send(&router, Method::GET, &format!("/api/agents/{KIT}"), None).await?;
    assert_eq!(after, before);
    Ok(())
}
