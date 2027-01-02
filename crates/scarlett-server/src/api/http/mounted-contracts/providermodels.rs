use super::*;

const DEFAULT_PACKS: &str = "[{\"id\":\"synthetic-fast\",\"name\":\"Synthetic Fast\",\"models\":[{\"modelId\":\"offline-fixture/synthetic-model\",\"thinkingLevel\":\"low\"},{\"modelId\":\"offline-fixture/synthetic-precise\",\"thinkingLevel\":\"high\"}]}]";

#[tokio::test]
async fn mounted_model_preferences_round_trip_defaults_and_packs() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let schema_ready: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(
        schema_ready,
        "mounted fixture must install model preference schema before requests"
    );

    let (status, cold) = send(&router, Method::GET, "/web/config/default-model", None).await?;
    assert_eq!(status, StatusCode::OK, "{cold}");
    assert_eq!(cold["modelId"], Value::Null);
    assert_eq!(cold["modelPacks"], json!([]));

    let (status, updated_default) = send(
        &router,
        Method::PUT,
        "/web/config/default-model",
        Some(json!({"modelId":" fixture-provider/model-default "})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated_default}");
    assert_eq!(updated_default["modelId"], "fixture-provider/model-default");
    let (status, default_readback) =
        send(&router, Method::GET, "/web/config/default-model", None).await?;
    assert_eq!(status, StatusCode::OK, "{default_readback}");
    assert_eq!(
        default_readback["modelId"],
        "fixture-provider/model-default"
    );
    assert_eq!(
        default_readback["modelPacks"][0]["models"][0]["modelId"],
        "fixture-provider/model-default"
    );

    let packs: Value = serde_json::from_str(DEFAULT_PACKS)?;
    let (status, saved_packs) = send(
        &router,
        Method::PUT,
        "/web/config/model-packs",
        Some(json!({"modelPacks":packs,"defaultModelPackId":"synthetic-fast"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved_packs}");
    assert_eq!(saved_packs["modelId"], "offline-fixture/synthetic-model");
    assert_eq!(saved_packs["defaultModelPackId"], "synthetic-fast");
    assert_eq!(
        saved_packs["modelPacks"][0]["models"][1]["modelId"],
        "offline-fixture/synthetic-precise"
    );

    let (status, readback) = send(&router, Method::GET, "/web/config/default-model", None).await?;
    assert_eq!(status, StatusCode::OK, "{readback}");
    assert_eq!(readback["modelPacks"][0]["id"], "synthetic-fast");
    assert_eq!(
        readback["modelPacks"][0]["models"][1]["thinkingLevel"],
        "high"
    );
    assert_eq!(readback["defaultModelPackId"], "synthetic-fast");

    let (status, rejected) = send(
        &router,
        Method::PUT,
        "/web/config/model-packs",
        Some(json!({"modelPacks":[{"id":"empty","name":"Empty","models":[]}],"defaultModelPackId":"empty"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"], "invalid_model_packs");
    let (status, unchanged) = send(&router, Method::GET, "/web/config/default-model", None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["defaultModelPackId"], "synthetic-fast");
    assert_eq!(unchanged["modelId"], saved_packs["modelId"]);
    assert_eq!(unchanged["modelPacks"], saved_packs["modelPacks"]);
    Ok(())
}

#[tokio::test]
async fn mounted_project_model_pack_head_update_is_persisted_and_project_scoped() -> TestResult {
    const PROJECT: &str = "00000000-0000-4000-8000-000000000091";
    const OTHER_PROJECT: &str = "00000000-0000-4000-8000-000000000092";

    let fx = fixture().await?;
    let router = catalog_router(&fx);
    for (id, provider_id, name) in [
        (
            "00000000-0000-4000-8000-000000000093",
            "shared-alpha",
            "Shared Alpha",
        ),
        (
            "00000000-0000-4000-8000-000000000094",
            "shared-beta",
            "Shared Beta",
        ),
    ] {
        sqlx::query(
            "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', $2, $3, 'http://127.0.0.1:9/not-called', NULL, NULL, $4::jsonb, now(), now())",
        )
        .bind(id)
        .bind(provider_id)
        .bind(name)
        .bind(json!(["shared-model"]))
        .execute(&fx.pool)
        .await?;
    }

    let (status, catalog) =
        send(&router, Method::GET, "/web/config/models?scope=org", None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    let models = catalog["models"]
        .as_array()
        .ok_or("model catalog omitted models")?;
    for (provider_id, model_id) in [
        ("shared-alpha", "shared-alpha/shared-model"),
        ("shared-beta", "shared-beta/shared-model"),
    ] {
        let model = models
            .iter()
            .find(|model| model["id"] == model_id)
            .ok_or("model catalog collapsed providers exposing the same model name")?;
        assert_eq!(model["provider"], provider_id);
        assert_eq!(model["modelName"], "shared-model");
    }

    let packs = json!([{
        "id":"shared-model",
        "name":"Shared model providers",
        "models":[
            {"modelId":"shared-alpha/shared-model","thinkingLevel":"low"},
            {"modelId":"shared-beta/shared-model","thinkingLevel":"high"}
        ]
    }]);
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, default_thinking_level, model_packs, default_model_pack_id, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Shared model target', 'factory', 'shared-alpha/shared-model', 'low', $2::jsonb, 'shared-model', now(), now()), ($3::uuid, 'local', 'local', 'Shared model peer', 'factory', 'shared-alpha/shared-model', 'low', $2::jsonb, 'shared-model', now(), now())",
    )
    .bind(PROJECT)
    .bind(&packs)
    .bind(OTHER_PROJECT)
    .execute(&fx.pool)
    .await?;

    let (status, updated) = send(
        &router,
        Method::PATCH,
        &format!("/web/factory/projects/{PROJECT}"),
        Some(json!({"defaultModelId":"shared-beta/shared-model"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(
        updated["project"]["defaultModelId"],
        "shared-beta/shared-model"
    );
    assert_eq!(
        updated["project"]["modelPacks"][0]["models"][0]["modelId"],
        "shared-beta/shared-model"
    );

    let (status, readback) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{readback}");
    assert_eq!(
        readback["project"]["defaultModelId"],
        "shared-beta/shared-model"
    );
    assert_eq!(readback["project"]["defaultModelPackId"], "shared-model");
    assert_eq!(
        readback["project"]["modelPacks"][0]["models"],
        json!([
            {"modelId":"shared-beta/shared-model","thinkingLevel":"low"}
        ])
    );

    let (status, other) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{OTHER_PROJECT}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(
        other["project"]["defaultModelId"],
        "shared-alpha/shared-model"
    );
    assert_eq!(other["project"]["modelPacks"], packs);
    Ok(())
}

#[tokio::test]
async fn mounted_model_catalog_and_status_routes_expose_local_data() -> TestResult {
    const SYNTHETIC_ORG_KEY: &str = "synthetic embedded org key";

    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, features) = send(&router, Method::GET, "/web/config/features", None).await?;
    assert_eq!(status, StatusCode::OK, "{features}");
    assert_eq!(features["knowledge"], true);
    assert_eq!(features["mcp"], false);

    let (status, versions) = send(&router, Method::GET, "/web/config/versions", None).await?;
    assert_eq!(status, StatusCode::OK, "{versions}");
    assert_eq!(versions["nodeVersion"], "v24.14.0");
    assert_eq!(versions["packages"][0]["name"], "@scarlett/code-sdk");
    assert_eq!(versions["packages"][0]["version"], "1.22.0-alpha.12");

    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'offline-fixture', 'Offline fixture', 'http://127.0.0.1:9/not-called', NULL, NULL, $2::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-000000000069")
    .bind(json!(["synthetic-model"]))
    .execute(&fx.pool)
    .await?;

    let (status, models) = send(&router, Method::GET, "/web/config/models?scope=org", None).await?;
    assert_eq!(status, StatusCode::OK, "{models}");
    let catalog = models["models"]
        .as_array()
        .ok_or("model catalog omitted models")?;
    let synthetic = catalog
        .iter()
        .find(|model| model["id"] == "offline-fixture/synthetic-model")
        .ok_or("model catalog omitted synthetic local provider model")?;
    assert_eq!(synthetic["provider"], "offline-fixture");
    assert_eq!(synthetic["modelName"], "synthetic-model");

    let (status, providers_without_key) =
        send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{providers_without_key}");
    let descriptors = providers_without_key["providers"]
        .as_array()
        .ok_or("provider catalog omitted providers")?;
    let offline_without_key = descriptors
        .iter()
        .find(|provider| provider["provider"] == "offline-fixture")
        .ok_or("provider catalog omitted synthetic local provider without a key")?;
    assert_eq!(offline_without_key["custom"], true);
    assert_eq!(offline_without_key["source"], "none");
    assert!(offline_without_key.get("orgKey").is_none());
    assert!(offline_without_key.get("orgCredential").is_none());

    let storage =
        crate::units::agent_controller::test_support::storage_at(&fx.url);
    let org_key = storage.sandbox_env_key.encrypt(&SYNTHETIC_ORG_KEY)?;
    sqlx::query(
        "UPDATE custom_providers SET api_key = $1, updated_at = now() \
         WHERE org_id = 'local' AND provider_id = 'offline-fixture'",
    )
    .bind(&org_key)
    .execute(&fx.pool)
    .await?;

    let (status, providers_with_key) =
        send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{providers_with_key}");
    let descriptors = providers_with_key["providers"]
        .as_array()
        .ok_or("provider catalog omitted providers")?;
    let offline_with_key = descriptors
        .iter()
        .find(|provider| provider["provider"] == "offline-fixture")
        .ok_or("provider catalog omitted synthetic local provider with stored key")?;
    assert_eq!(offline_with_key["custom"], true);
    assert_eq!(offline_with_key["source"], "stored-org");
    assert_eq!(offline_with_key["orgKey"], true);
    assert_eq!(offline_with_key["orgCredential"], "api_key");
    let providers_with_key_json = providers_with_key.to_string();
    assert!(!providers_with_key_json.contains(SYNTHETIC_ORG_KEY));
    assert!(!providers_with_key_json.contains(&org_key));
    Ok(())
}

#[tokio::test]
async fn mounted_session_model_selection_persists_the_selected_synthetic_model() -> TestResult {
    const PROJECT: &str = "00000000-0000-4000-8000-000000000071";
    const THREAD: &str = "mounted-providermodels-session-thread";

    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let packs: Value = serde_json::from_str(DEFAULT_PACKS)?;
    let endpoint = format!(
        "http://{}/v1",
        tokio::net::TcpListener::bind("127.0.0.1:0")
            .await?
            .local_addr()?
    );
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'offline-fixture', 'Offline fixture', $2, NULL, NULL, $3::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-000000000073")
    .bind(endpoint)
    .bind(json!(["synthetic-model", "synthetic-precise"]))
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, default_thinking_level, model_packs, default_model_pack_id, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Synthetic model route fixture', 'factory', 'offline-fixture/synthetic-model', 'low', $2::jsonb, 'synthetic-fast', now(), now())",
    )
    .bind(PROJECT)
    .bind(packs)
    .execute(&fx.pool)
    .await?;

    let (status, _, started) = raw_project(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(PROJECT),
        Some(json!({"sessionId":PROJECT,"resourceId":PROJECT,"threadId":THREAD})),
    )
    .await?;
    let started: Value = serde_json::from_slice(&started)?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["sessionId"], PROJECT);
    assert_eq!(started["threadId"], THREAD);

    let (status, fresh_catalog) = send(
        &router,
        Method::GET,
        &format!("/web/config/models?resourceId={PROJECT}&threadId={THREAD}&sessionId={PROJECT}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fresh_catalog}");
    assert_eq!(
        fresh_catalog["modelSelection"],
        json!({"kind":"pack","packId":"synthetic-fast"})
    );
    assert_eq!(
        fresh_catalog["defaultModelId"],
        "offline-fixture/synthetic-model"
    );
    assert_eq!(fresh_catalog["defaultModelPackId"], "synthetic-fast");
    assert_eq!(
        fresh_catalog["modelPacks"][0]["models"][0]["modelId"],
        "offline-fixture/synthetic-model"
    );

    let (status, selection) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(json!({"resourceId":PROJECT,"sessionId":PROJECT,"threadId":THREAD,"selection":{"kind":"pack","packId":"synthetic-fast"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{selection}");
    assert_eq!(
        selection["modelSelection"],
        json!({"kind":"pack","packId":"synthetic-fast"})
    );

    let metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        metadata["currentModelId"],
        "offline-fixture/synthetic-model"
    );
    assert_eq!(metadata["thinkingLevel"], "low");
    assert_eq!(
        metadata["factoryModelSelection"],
        json!({"kind":"pack","packId":"synthetic-fast"})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_session_model_selection_rejects_unsupported_chat_route_without_changing_thread_state()
-> TestResult {
    const PROJECT: &str = "00000000-0000-4000-8000-000000000091";
    const THREAD: &str = "mounted-providermodels-unsupported-thread";

    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let packs: Value = serde_json::from_str(DEFAULT_PACKS)?;
    let endpoint = format!(
        "http://{}/v1",
        tokio::net::TcpListener::bind("127.0.0.1:0")
            .await?
            .local_addr()?
    );
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'offline-fixture', 'Offline fixture', $2, NULL, NULL, $3::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-000000000092")
    .bind(endpoint)
    .bind(json!(["synthetic-model", "synthetic-precise"]))
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, default_thinking_level, model_packs, default_model_pack_id, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Unsupported model route fixture', 'factory', 'offline-fixture/synthetic-model', 'low', $2::jsonb, 'synthetic-fast', now(), now())",
    )
    .bind(PROJECT)
    .bind(packs)
    .execute(&fx.pool)
    .await?;
    let (status, _, started) = raw_project(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(PROJECT),
        Some(json!({"sessionId":PROJECT,"resourceId":PROJECT,"threadId":THREAD})),
    )
    .await?;
    let started: Value = serde_json::from_slice(&started)?;
    assert_eq!(status, StatusCode::OK, "{started}");

    let (status, configured) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(json!({"resourceId":PROJECT,"sessionId":PROJECT,"threadId":THREAD,"selection":{"kind":"model","modelId":"offline-fixture/synthetic-model"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{configured}");
    assert_eq!(configured["modelSelection"], json!({"kind":"model"}));
    let (status, catalog) = send(
        &router,
        Method::GET,
        &format!("/web/config/models?resourceId={PROJECT}&threadId={THREAD}&sessionId={PROJECT}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(catalog["modelSelection"], json!({"kind":"model"}));

    let initial: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(initial["currentModelId"], "offline-fixture/synthetic-model");
    let (status, rejected) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(json!({"resourceId":PROJECT,"sessionId":PROJECT,"threadId":THREAD,"selection":{"kind":"model","modelId":"offline-fixture/not-configured"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"], "unsupported_chat_route");
    assert_eq!(
        rejected["message"],
        super::super::model_chat_route::INVALID_CUSTOM_ROUTE_REASON
    );
    let after: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after, initial);
    Ok(())
}

#[tokio::test]
async fn mounted_session_model_selection_rejects_stale_pack_without_changing_thread_state()
-> TestResult {
    const PROJECT: &str = "00000000-0000-4000-8000-000000000081";
    const THREAD: &str = "mounted-providermodels-stale-thread";

    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let packs: Value = serde_json::from_str(DEFAULT_PACKS)?;
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'offline-fixture', 'Offline fixture', 'http://127.0.0.1:9/not-called', NULL, NULL, $2::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-000000000082")
    .bind(json!(["synthetic-model", "synthetic-precise"]))
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, default_model_id, default_thinking_level, model_packs, default_model_pack_id, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Synthetic stale-pack fixture', 'factory', 'offline-fixture/synthetic-model', 'low', $2::jsonb, 'synthetic-fast', now(), now())",
    )
    .bind(PROJECT)
    .bind(packs)
    .execute(&fx.pool)
    .await?;
    let (status, _, started) = raw_project(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(PROJECT),
        Some(json!({"sessionId":PROJECT,"resourceId":PROJECT,"threadId":THREAD})),
    )
    .await?;
    let started: Value = serde_json::from_slice(&started)?;
    assert_eq!(status, StatusCode::OK, "{started}");

    let initial: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let (status, stale) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(json!({"resourceId":PROJECT,"sessionId":PROJECT,"threadId":THREAD,"selection":{"kind":"pack","packId":"removed-pack"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{stale}");
    assert_eq!(stale["error"], "model_pack_not_found");
    let after: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(THREAD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after, initial);
    Ok(())
}
