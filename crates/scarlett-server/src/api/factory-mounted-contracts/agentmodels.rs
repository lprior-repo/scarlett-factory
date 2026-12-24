use super::*;
use std::sync::{Arc, Mutex};

use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::Value;

const AGENT: &str = "model-selection-contract-agent";

async fn seed_agent(router: &Router) -> TestResult<Value> {
    let (status,agent)=send(router,Method::POST,"/api/stored/agents",Some(json!({
 "id":AGENT,"name":"Contract model agent","instructions":"Instructions",
 "model":{"provider":"openai","name":"gpt-4o-mini"},
 "modelList":[{"id":"primary","provider":"openai","modelId":"gpt-4o-mini","enabled":true,"maxRetries":0},{"id":"backup","provider":"anthropic","modelId":"claude-3-5-haiku","enabled":true,"maxRetries":1}]
 }))).await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    Ok(agent)
}

async fn capture_model(
    State(captured): State<Arc<Mutex<Vec<Value>>>>,
    Json(body): Json<Value>,
) -> Response {
    if let Ok(mut requests) = captured.lock() {
        requests.push(body);
    }
    Json(json!({
        "id":"resp-agent-model-selection",
        "output":[{"type":"message","id":"msg-agent-model-selection","role":"assistant","content":[{"type":"output_text","text":"Model selection reached the provider"}]}],
        "status":"completed",
        "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
    })).into_response()
}

#[tokio::test]
async fn mounted_model_selection_and_reset_are_visible_to_agent_reads_and_generation() -> TestResult
{
    let fx = fixture().await?;

    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", post(capture_model))
        .with_state(Arc::clone(&captured));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "agent-model-selection-test".to_owned(),
        },
    ));

    let seeded = seed_agent(&router).await?;
    let (status, before) =
        send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["modelList"][0]["model"]["modelId"], "gpt-4o-mini");

    let (status, updated) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/model"),
        Some(json!({"provider":"openai","modelId":"gpt-4.1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated, json!({"message":"Agent model updated"}));
    let (status, detail) =
        send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["modelId"], "gpt-4.1");
    let (status, list) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list[AGENT]["modelId"], "gpt-4.1");
    assert_eq!(list[AGENT]["id"], AGENT);
    assert_eq!(list[AGENT]["instructions"], "Instructions");
    for (field, value) in detail.as_object().ok_or("agent detail is not an object")? {
        assert_eq!(&list[AGENT][field], value, "{field}");
    }
    assert!(list[AGENT].get("authorId").is_none(), "{list}");

    let (status, generated) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/generate"),
        Some(json!({"messages":"Say hello","runId":"agent-model-selection-run"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    assert_eq!(generated["text"], "Model selection reached the provider");
    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/clone"),
        Some(json!({"newId":"selected-clone","newName":"Selected clone"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    assert_eq!(cloned["model"]["name"], "gpt-4.1");
    let version = &seeded["resolvedVersionId"];
    let (status, detail) = send(
        &router,
        Method::GET,
        &format!(
            "/api/agents/{AGENT}?versionId={}",
            version.as_str().ok_or("missing version")?
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["modelId"], "gpt-4o-mini");
    for (run, options, expected) in [
        (
            "pinned",
            json!({"versions":{"agents":{(AGENT):{"versionId":version}}}}),
            StatusCode::OK,
        ),
        (
            "override",
            json!({"model":"openai/gpt-4.1-mini"}),
            StatusCode::OK,
        ),
        (
            "foreign",
            json!({"versions":{"agents":{(AGENT):{"versionId":cloned["resolvedVersionId"]}}}}),
            StatusCode::NOT_FOUND,
        ),
        (
            "invalid",
            json!({"versions":{"agents":{(AGENT):{"status":"missing"}}}}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut body = options;
        body["runId"] = json!(run);
        body["messages"] = json!("Say hello");
        let (status, result) = send(
            &router,
            Method::POST,
            &format!("/api/agents/{AGENT}/generate"),
            Some(body),
        )
        .await?;
        assert_eq!(status, expected, "{result}");
    }
    {
        let requests = captured
            .lock()
            .map_err(|_| "provider capture lock poisoned")?;
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1]["model"], "gpt-4o-mini");
        assert_eq!(requests[2]["model"], "gpt-4.1-mini");
        assert_eq!(requests[0]["model"], "gpt-4.1");
    }

    let (status, reset) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/model/reset"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert_eq!(reset, json!({"message":"Agent model reset to original"}));
    let (status, detail) =
        send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["modelId"], "gpt-4o-mini");
    server.abort();
    Ok(())
}

#[tokio::test]
async fn mounted_model_list_edits_update_detail_and_persist_editor_drafts() -> TestResult {
    let fx = fixture().await?;

    let router = router_for(&fx).await?;
    seed_agent(&router).await?;

    let (status, updated) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/models/backup"),
        Some(json!({"model":{"provider":"openai","modelId":"gpt-4.1","modelVersion":"v2"},"maxRetries":4,"enabled":false})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated, json!({"message":"Model updated in model list"}));
    let (status, detail) =
        send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["modelList"][1]["model"]["provider"], "openai");
    assert_eq!(detail["modelList"][1]["model"]["modelId"], "gpt-4.1");
    assert_eq!(detail["modelList"][1]["maxRetries"], 4);
    assert_eq!(detail["modelList"][1]["enabled"], false);

    let (status, reordered) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/models/reorder"),
        Some(json!({"reorderedModelIds":["backup","primary"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reordered}");
    assert_eq!(reordered, json!({"message":"Model list reordered"}));
    let (status, detail) =
        send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["modelList"][0]["id"], "backup");
    assert_eq!(detail["modelList"][1]["id"], "primary");
    assert_eq!(detail["modelId"], "gpt-4o-mini");

    let (status, persisted) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/{AGENT}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{persisted}");
    assert_eq!(persisted["modelList"][0]["id"], "backup");
    Ok(())
}

#[tokio::test]
async fn mounted_model_selection_rejects_invalid_bodies_and_unknown_configs_without_mutation()
-> TestResult {
    let fx = fixture().await?;

    let router = router_for(&fx).await?;
    seed_agent(&router).await?;

    let (status, invalid) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/model"),
        Some(json!({"provider":7,"modelId":"x"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");

    let (status, missing) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/models/missing"),
        Some(json!({"enabled":false})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["error"], "Model config with id missing not found");

    let (status, detail) =
        send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["modelList"][0]["model"]["modelId"], "gpt-4o-mini");
    Ok(())
}

#[tokio::test]
async fn mounted_model_selection_rejects_blank_provider_or_model_without_replacing_prior_values()
-> TestResult {
    let fx = fixture().await?;

    let router = router_for(&fx).await?;
    seed_agent(&router).await?;

    let (status, selected) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/model"),
        Some(json!({"provider":"openai","modelId":"gpt-4.1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{selected}");

    for invalid in [
        json!({"provider":"","modelId":"gpt-4.2"}),
        json!({"provider":"   ","modelId":"gpt-4.2"}),
        json!({"provider":"openai","modelId":""}),
        json!({"provider":"openai","modelId":" \t "}),
    ] {
        let (status, response) = send(
            &router,
            Method::POST,
            &format!("/api/agents/{AGENT}/model"),
            Some(invalid),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");

        let (status, detail) =
            send(&router, Method::GET, &format!("/api/agents/{AGENT}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["provider"], "openai");
        assert_eq!(detail["modelId"], "gpt-4.1");
    }

    let (status, edited) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/models/primary"),
        Some(
            json!({"model":{"provider":"anthropic","modelId":"claude-3-7-sonnet"},"maxRetries":3}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");

    let (status, rejected) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/models/primary"),
        Some(json!({"model":{"provider":" ","modelId":"invalid-model"},"maxRetries":9})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");

    let (status, draft) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/{AGENT}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["modelList"][0]["model"]["provider"], "anthropic");
    assert_eq!(
        draft["modelList"][0]["model"]["modelId"],
        "claude-3-7-sonnet"
    );
    assert_eq!(draft["modelList"][0]["maxRetries"], 3);
    Ok(())
}

#[tokio::test]
async fn model_selections_survive_a_restart_until_they_are_reset() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    seed_agent(&router).await?;
    let select = |router: Router, agent: &'static str, model: &'static str| async move {
        send(
            &router,
            Method::POST,
            &format!("/api/agents/{agent}/model"),
            Some(json!({"provider":"openai","modelId":model})),
        )
        .await
    };
    for (agent, model) in [
        (AGENT, "gpt-4.1"),
        ("code-agent", "gpt-4o"),
        ("code-agent", "gpt-4o"),
    ] {
        let (status, updated) = select(router.clone(), agent, model).await?;
        assert_eq!(status, StatusCode::OK, "{updated}");
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_agent_model_selections")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(rows, 2, "a repeated selection keeps one row per agent");

    let restarted = router_for(&fx).await?;
    let (status, list) = send(&restarted, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list[AGENT]["modelId"], "gpt-4.1");
    assert_eq!(list["code-agent"]["modelId"], "gpt-4o");
    let (_, detail) = send(
        &restarted,
        Method::GET,
        &format!("/api/agents/{AGENT}"),
        None,
    )
    .await?;
    assert_eq!(detail["modelId"], "gpt-4.1");

    let (status, edited) = send(
        &restarted,
        Method::POST,
        &format!("/api/agents/{AGENT}/models/reorder"),
        Some(json!({"reorderedModelIds":["backup","primary"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");
    let (_, expected) = send(
        &restarted,
        Method::GET,
        &format!("/api/agents/{AGENT}"),
        None,
    )
    .await?;
    assert_eq!(expected["modelList"][0]["id"], "backup");
    let restarted = router_for(&fx).await?;
    let (_, detail) = send(
        &restarted,
        Method::GET,
        &format!("/api/agents/{AGENT}"),
        None,
    )
    .await?;
    assert_eq!(detail, expected);

    for agent in [AGENT, "code-agent"] {
        let (status, reset) = send(
            &restarted,
            Method::POST,
            &format!("/api/agents/{agent}/model/reset"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reset}");
    }
    let restarted = router_for(&fx).await?;
    let (_, detail) = send(
        &restarted,
        Method::GET,
        &format!("/api/agents/{AGENT}"),
        None,
    )
    .await?;
    assert_eq!(detail["modelId"], "gpt-4o-mini");
    assert_eq!(detail["modelList"][0]["id"], "primary");
    let (_, code_agent) = send(&restarted, Method::GET, "/api/agents/code-agent", None).await?;
    assert_ne!(code_agent["modelId"], "gpt-4o");
    Ok(())
}

#[tokio::test]
async fn unreadable_model_selections_never_run_the_original_model() -> TestResult {
    let fx = fixture().await?;
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", post(capture_model))
        .with_state(Arc::clone(&captured));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    seed_agent(&router_for(&fx).await?).await?;
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "agent-model-selection-test".to_owned(),
        },
    ));
    sqlx::query("ALTER TABLE scarlett_agent_model_selections RENAME TO hidden_model_selections")
        .execute(&fx.pool)
        .await?;
    let generate = format!("/api/agents/{AGENT}/generate");
    let body = json!({"messages":"Say hello"});
    let (status, failed) = send(&router, Method::POST, &generate, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
    let (status, failed) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{AGENT}/model"),
        Some(json!({"provider":"openai","modelId":"gpt-4.1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
    assert!(
        captured
            .lock()
            .map_err(|_| "provider capture lock poisoned")?
            .is_empty()
    );

    sqlx::query("ALTER TABLE hidden_model_selections RENAME TO scarlett_agent_model_selections")
        .execute(&fx.pool)
        .await?;
    let (status, generated) = send(&router, Method::POST, &generate, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    let requests = captured
        .lock()
        .map_err(|_| "provider capture lock poisoned")?;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], "gpt-4o-mini");
    server.abort();
    Ok(())
}
