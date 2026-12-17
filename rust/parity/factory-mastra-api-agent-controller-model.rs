use axum::{
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    ProjectReads, Registry, controller_not_found, json_kind, lifecycle::CreateError, native_json,
    session_not_started,
};
use crate::units::hono_decode_component;
use mastra_contracts::v8_json_diagnostic::json_parse_error;

pub(super) fn thinking_level(level: &str) -> Option<&str> {
    matches!(level, "off" | "low" | "medium" | "high" | "xhigh" | "max").then_some(level)
}

pub(super) fn state_changed(level: &str, metadata: &Value) -> Value {
    let threshold = |key, default: u32| {
        metadata
            .get(key)
            .filter(|value| value.is_number())
            .cloned()
            .unwrap_or_else(|| Value::from(default))
    };
    json!({"type":"state_changed","state":{
        "projectPath":"",
        "projectName":"",
        "factoryOrgUnresolved":true,
        "skipGlobalInstructions":true,
        "configDir":".mastracode",
        "gitBranch":"",
        "observationThreshold":threshold("observationThreshold", 30_000),
        "reflectionThreshold":threshold("reflectionThreshold", 40_000),
        "cavemanObservations":false,
        "observeAttachments":"auto",
        "thinkingLevel":level,
        "yolo":true,
        "permissionRules":{"categories":{},"tools":{}},
        "smartEditing":true,
        "notifications":"off",
        "tasks":[],
        "sandboxAllowedPaths":[],
        "pluginSkillPaths":[],
        "pluginCommandPaths":[],
        "pluginInstructions":[],
        "activePlan":null,
        "observerModelSelection":"auto",
        "reflectorModelSelection":"auto"
    },"changedKeys":["thinkingLevel"]})
}

pub(super) async fn select(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Response {
    let (model, thinking) = match parse_body(raw_body, headers) {
        Ok(selection) => selection,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                headers,
            );
        }
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let (status, body) = match registry
        .select_model(storage, &session_id, &model, thinking.as_deref())
        .await
    {
        Ok(true) => (StatusCode::OK, json!({"ok":true})),
        Ok(false) => (StatusCode::NOT_FOUND, session_not_started(&session_id)),
        Err(CreateError::Denied) => (StatusCode::NOT_FOUND, json!({"error":"Session not found"})),
        Err(CreateError::Database(error)) => {
            tracing::error!(%error, "controller model selection storage failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error switching controller model"}),
            )
        }
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":error.to_string()}),
        ),
    };
    native_json(status, body, headers)
}

fn parse_body(
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Result<(String, Option<String>), Vec<Value>> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type.contains("application/json") {
        return Err(vec![root_undefined()]);
    }
    let Some(bytes) = raw_body else {
        return Err(vec![root_undefined()]);
    };
    let text = String::from_utf8_lossy(bytes);
    if text.trim().is_empty() {
        return Err(vec![root_undefined()]);
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(value) => parse_value(&value),
        Err(error) => {
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            Err(vec![json!({"field":"body","message":message})])
        }
    }
}

fn root_undefined() -> Value {
    json!({"field":"root","message":"Invalid input: expected object, received undefined"})
}

fn parse_value(value: &Value) -> Result<(String, Option<String>), Vec<Value>> {
    let Value::Object(body) = value else {
        let received = json_kind(value);
        return Err(vec![
            json!({"field":"root","message":format!("Invalid input: expected object, received {received}")}),
        ]);
    };
    let mut issues = Vec::new();
    let input = body.get("modelId");
    let model = input.and_then(Value::as_str);
    if model.is_none() {
        let received = input.map_or("undefined", json_kind);
        issues.push(json!({"field":"modelId","message":format!("Invalid input: expected string, received {received}")}));
    }
    let level = body.get("thinkingLevel");
    let thinking = level.and_then(Value::as_str).and_then(thinking_level);
    if level.is_some() && thinking.is_none() {
        issues.push(json!({"field":"thinkingLevel","message":r#"Invalid option: expected one of "off"|"low"|"medium"|"high"|"xhigh"|"max""#}));
    }
    match model {
        Some(model) if issues.is_empty() => Ok((model.to_owned(), thinking.map(str::to_owned))),
        _ => Err(issues),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{registry, storage};
    use super::*;
    use crate::units::factory_mastra_api_agent_controller::BODY_LIMIT;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request},
    };

    const PIN: &[u8] = include_bytes!("rust-controller-model-select-glm-original.json");

    #[tokio::test]
    async fn mounted_model_selection_replays_owner_scoped_custom_model_without_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        use axum::{
            Json, Router,
            body::Body,
            http::{Request, StatusCode, header},
            routing::post,
        };
        use replay_db_rs::{ReplayDb, ToolPaths};
        use std::sync::{Arc, Mutex};
        use tokio::{
            net::TcpListener,
            sync::{Notify, watch},
            task::JoinSet,
        };
        use tower::ServiceExt;

        const PROJECT: &str = "ad100000-0000-4000-8000-000000000001";
        const USER_KEY: &str = "selector-user-synthetic-key";
        const USER_HEADER: &str = "selector-user-synthetic-header";
        const ORG_KEY: &str = "selector-org-synthetic-key";
        const ORG_HEADER: &str = "selector-org-synthetic-header";

        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let observed = Arc::clone(&requests);
        let provider = Router::new().route(
            "/v1/chat/completions",
            post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let observed = Arc::clone(&observed);
                async move {
                    if let Ok(mut requests) = observed.lock() {
                        requests.push(json!({
                            "model": body["model"],
                            "authorization": headers.get("authorization").and_then(|value| value.to_str().ok()),
                            "scope": headers.get("x-turn-scope").and_then(|value| value.to_str().ok()),
                        }));
                    }
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        "data: {\"choices\":[{\"delta\":{\"content\":\"pong\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let mut provider_server = JoinSet::new();
        provider_server.spawn(async move { axum::serve(listener, provider).await });

        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage = super::super::test_support::storage_at(&db.url());
        storage.integrations = &["github"];
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        crate::fresh_schema::reconcile_mastra_tables(&storage.pool).await?;
        crate::units::factory_custom_provider_readiness::ensure_schemas(
            &mut *storage.pool.acquire().await?,
        )
        .await?;
        sqlx::raw_sql(&format!(
            r#"
            INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,created_at,updated_at)
            VALUES ('{PROJECT}','local','local','selection replay','user',now(),now());
            INSERT INTO factory_project_source_control_connections
                (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
            VALUES ('ad100000-0000-4000-8000-000000000002','{PROJECT}','github','fixture','local',now());
            INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at)
            VALUES ('ad100000-0000-4000-8000-000000000003',
                    'ad100000-0000-4000-8000-000000000002','repo-fixture',now(),now());
            INSERT INTO source_control_sessions
                (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,sandbox_workdir,materialized_at,created_at,updated_at)
            VALUES ('ad100000-0000-4000-8000-000000000004','selector-owner-session',
                    'ad100000-0000-4000-8000-000000000003','{PROJECT}','local','selector-user',
                    'work','main','shared','/unused',now(),now(),now());
            INSERT INTO user_default_models
                (id,org_id,user_id,model_id,thinking_level,model_packs,default_model_pack_id,updated_at)
            VALUES ('ad100000-0000-4000-8000-000000000005','local','selector-user','openai/owner-default','medium',
                    '[{{"id":"owner-pack","name":"Owner pack","models":[{{"modelId":"openai/owner-default","thinkingLevel":"medium"}}]}}]'::jsonb,
                    'owner-pack',now());
            INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
            VALUES ('selector-owner-thread','{PROJECT}','','{{"factorySessionId":"selector-owner-session","currentModelId":"openai/owner-default","factoryModelSelection":{{"kind":"pack","packId":"owner-pack"}}}}',now(),now());
            "#
        )).execute(&storage.pool).await?;
        for (table, id, owner, key, header_value) in [
            (
                "user_custom_providers",
                "ad100000-0000-4000-8000-000000000006",
                "selector-user",
                USER_KEY,
                USER_HEADER,
            ),
            (
                "custom_providers",
                "ad100000-0000-4000-8000-000000000007",
                "local",
                ORG_KEY,
                ORG_HEADER,
            ),
        ] {
            let query = if table == "user_custom_providers" {
                "INSERT INTO user_custom_providers (id,org_id,user_id,created_by,provider_id,name,url,api_key,auth_scheme,headers,models,created_at,updated_at) VALUES ($1::uuid,'local',$2,$2,'turn-oracle-provider','Turn Oracle',$3,$4,'bearer',$5,'[\"alpha\"]'::jsonb,now(),now())"
            } else {
                "INSERT INTO custom_providers (id,org_id,created_by,provider_id,name,url,api_key,auth_scheme,headers,models,created_at,updated_at) VALUES ($1::uuid,'local',$2,'turn-oracle-provider','Turn Oracle',$3,$4,'bearer',$5,'[\"alpha\"]'::jsonb,now(),now())"
            };
            sqlx::query(query)
                .bind(id)
                .bind(owner)
                .bind(format!("http://{address}/v1"))
                .bind(storage.sandbox_env_key.encrypt(&key)?)
                .bind(
                    storage
                        .sandbox_env_key
                        .encrypt(&json!([{"name":"X-Turn-Scope","value":header_value}]))?,
                )
                .execute(&storage.pool)
                .await?;
        }

        let (stop, shutdown) = watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
        let app = crate::units::router(
            storage.clone(),
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            runtime,
        )
        .layer(axum::Extension(Arc::new(
            crate::units::CustomProviders::new(
                storage.pool.clone(),
                storage.sandbox_env_key.clone(),
                false,
            ),
        )));
        let response = app.clone().oneshot(
            Request::post("/api/agent-controller/code/sessions")
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"sessionId":"selector-owner-session","resourceId":PROJECT,"threadId":"selector-owner-thread"}).to_string()))?,
        ).await?;
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/agent-controller/code/sessions/selector-owner-session/model")
                    .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"modelId":"standalone/intentional"}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let metadata: Value = sqlx::query_scalar(
            "SELECT metadata FROM mastra_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(metadata["currentModelId"], "standalone/intentional");
        assert_eq!(metadata["factoryModelSelection"], json!({"kind":"model"}));

        let response = app.clone().oneshot(
            Request::put("/web/config/session-model")
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({
                    "resourceId":PROJECT,
                    "sessionId":"selector-owner-session",
                    "threadId":"selector-owner-thread",
                    "selection":{"kind":"model","modelId":" turn-oracle-provider/alpha ","thinkingLevel":"medium"}
                }).to_string()))?,
        ).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let metadata: Value = sqlx::query_scalar(
            "SELECT metadata FROM mastra_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(metadata["currentModelId"], "turn-oracle-provider/alpha");
        assert_eq!(metadata["factoryModelSelection"], json!({"kind":"model"}));

        let response = app
            .clone()
            .oneshot(
                Request::post(
                    "/api/agent-controller/code/sessions/selector-owner-session/messages",
                )
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"message":"Say pong."}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let request = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(requests) = requests.lock()
                    && let Some(request) = requests.first()
                {
                    break request.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(request["model"], "alpha");
        assert_eq!(request["authorization"], format!("Bearer {USER_KEY}"));
        assert_eq!(request["scope"], USER_HEADER);
        assert!(!request.to_string().contains(ORG_KEY));
        assert!(!request.to_string().contains(ORG_HEADER));
        let persisted: i64 = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let count = sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM mastra_messages WHERE thread_id='selector-owner-thread' AND role='assistant' AND content::text LIKE '%pong%'",
                )
                .fetch_one(&storage.pool)
                .await?;
                if count > 0 {
                    break Ok::<i64, sqlx::Error>(count);
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await??;
        assert_eq!(persisted, 1);
        stop.send(true)?;
        provider_server.abort_all();
        Ok(())
    }
    #[tokio::test]
    async fn switching_models_replaces_the_previous_pack_selection()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let storage = super::super::test_support::storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply(include_str!(
            "sql/factory-controller-model-select-glm-fixtures.sql"
        ))
        .await?;
        sqlx::query(r#"UPDATE mastra_threads SET metadata = '{"factoryModelSelection":{"kind":"pack","packId":"old-pack"},"currentModelId":"openai/old"}' WHERE id = 'ms-live'"#)
            .execute(&storage.pool).await?;
        let (status, _) = replay_with(
            &registry(),
            &storage,
            "code",
            "ms-live",
            Some(br#"{"modelId":"anthropic/new","thinkingLevel":"high"}"#),
            Some("application/json"),
        )
        .await;
        assert_eq!(status, 200);
        let chosen: Value =
            sqlx::query_scalar("SELECT metadata FROM mastra_threads WHERE id = 'ms-live'")
                .fetch_one(&storage.pool)
                .await?;
        assert_eq!(chosen["currentModelId"], "anthropic/new");
        assert_eq!(chosen["thinkingLevel"], "high");
        assert_eq!(chosen["factoryModelSelection"], json!({"kind":"model"}));
        Ok(())
    }

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    async fn replay_with(
        registry: &Registry,
        storage: &ProjectReads,
        controller: &str,
        session_id: &str,
        raw_body: Option<&[u8]>,
        content_type: Option<&str>,
    ) -> (u64, Value) {
        let mut builder = Request::builder().method(Method::POST).uri(format!(
            "/api/agent-controller/{controller}/sessions/{session_id}/model"
        ));
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        let request = builder.body(Body::empty()).expect("request builds");
        let (parts, _body) = request.into_parts();
        let response = select(
            registry,
            storage,
            controller,
            session_id,
            raw_body,
            &parts.headers,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    #[tokio::test]
    #[ignore = "needs the disposable PostgreSQL fixture lab"]
    async fn model_select_matches_pinned_capture() {
        super::super::test_support::isolate_controller_fixture(
            "factory-controller-model-select-glm-fixtures.sql",
        )
        .await;
        let rows = rows();
        let registry = registry();
        let storage = storage();
        let json = "application/json";
        type Case<'a> = (&'a str, &'a str, &'a str, Option<&'a [u8]>, Option<&'a str>);
        let cases: [Case<'_>; 28] = [
            (
                "select_empty_object",
                "code",
                "ms-live",
                Some(b"{}"),
                Some(json),
            ),
            (
                "select_invalid_model_number",
                "code",
                "ms-live",
                Some(b"{\"modelId\":7}"),
                Some(json),
            ),
            (
                "select_invalid_model_bool",
                "code",
                "ms-live",
                Some(b"{\"modelId\":false}"),
                Some(json),
            ),
            (
                "select_invalid_thinking_number",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/x\",\"thinkingLevel\":7}"),
                Some(json),
            ),
            (
                "select_invalid_thinking_value",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/x\",\"thinkingLevel\":\"impossible\"}"),
                Some(json),
            ),
            (
                "select_null_thinking",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/x\",\"thinkingLevel\":null}"),
                Some(json),
            ),
            (
                "select_multiple_issues",
                "code",
                "ms-live",
                Some(b"{\"modelId\":false,\"thinkingLevel\":7}"),
                Some(json),
            ),
            ("select_no_body", "code", "ms-live", None, None),
            (
                "select_empty_json_body",
                "code",
                "ms-live",
                Some(b""),
                Some(json),
            ),
            (
                "select_malformed_json",
                "code",
                "ms-live",
                Some(b"{invalid"),
                Some(json),
            ),
            (
                "select_malformed_text_plain",
                "code",
                "ms-live",
                Some(b"{invalid"),
                Some("text/plain"),
            ),
            (
                "select_plain_content_type_json",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/plain\"}"),
                Some("text/plain"),
            ),
            (
                "select_array_body",
                "code",
                "ms-live",
                Some(b"[1,2]"),
                Some(json),
            ),
            (
                "select_string_body",
                "code",
                "ms-live",
                Some(b"str"),
                Some(json),
            ),
            (
                "select_number_body",
                "code",
                "ms-live",
                Some(b"7"),
                Some(json),
            ),
            (
                "select_null_body",
                "code",
                "ms-live",
                Some(b"null"),
                Some(json),
            ),
            (
                "select_unknown_controller",
                "unknown",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/unknown\"}"),
                Some(json),
            ),
            (
                "select_unknown_controller_invalid_body",
                "unknown",
                "ms-live",
                Some(b"{}"),
                Some(json),
            ),
            (
                "select_malformed_unknown_controller",
                "unknown",
                "ms-live",
                Some(b"{invalid"),
                Some(json),
            ),
            (
                "select_known_model",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/known\"}"),
                Some(json),
            ),
            (
                "select_unknown_model",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"custom/synthetic/not-declared\"}"),
                Some(json),
            ),
            (
                "select_thinking_high",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/thinking\",\"thinkingLevel\":\"high\"}"),
                Some(json),
            ),
            (
                "select_thinking_off",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/thinking\",\"thinkingLevel\":\"off\"}"),
                Some(json),
            ),
            (
                "select_reselect_same",
                "code",
                "ms-live",
                Some(b"{\"modelId\":\"synthetic/thinking\"}"),
                Some(json),
            ),
            (
                "select_cold",
                "code",
                "ms-cold-thread",
                Some(b"{\"modelId\":\"synthetic/cold\"}"),
                Some(json),
            ),
            (
                "select_cold_thinking",
                "code",
                "ms-cold-thread",
                Some(b"{\"modelId\":\"synthetic/cold2\",\"thinkingLevel\":\"medium\"}"),
                Some(json),
            ),
            (
                "select_foreign",
                "code",
                "ms-foreign-thread",
                Some(b"{\"modelId\":\"synthetic/foreign\"}"),
                Some(json),
            ),
            (
                "select_never_started",
                "code",
                "ms-never",
                Some(b"{\"modelId\":\"synthetic/absent\"}"),
                Some(json),
            ),
        ];
        for (name, controller, session_id, raw_body, content_type) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) = replay_with(
                &registry,
                &storage,
                controller,
                session_id,
                raw_body,
                content_type,
            )
            .await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
