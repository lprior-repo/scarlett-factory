use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    ProjectReads, Registry, controller_not_found, json_kind, lifecycle::CreateError, native_json,
    session_not_started,
};
use crate::units::hono_decode_component;
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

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
        "configDir":".scarlettcode",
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
    scope: Option<&crate::units::contract::ProjectScope>,
) -> Response {
    let (model, thinking) = match parse_body(raw_body, headers) {
        Ok(selection) => selection,
        Err(issues) => {
            return super::invalid_body_response(issues, headers);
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
        .select_model_in(storage, &session_id, &model, thinking.as_deref(), scope)
        .await
    {
        Ok(true) => (StatusCode::OK, json!({"ok":true})),
        Ok(false) => (StatusCode::NOT_FOUND, session_not_started(&session_id)),
        Err(CreateError::Denied) => (StatusCode::NOT_FOUND, json!({"error":"Session not found"})),
        Err(CreateError::UnsupportedChatRoute(reason)) => (
            StatusCode::BAD_REQUEST,
            json!({"error":"unsupported_chat_route", "message":reason}),
        ),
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
    if !super::json_request(headers) {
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

    use super::*;
    use crate::units::agent_controller::BODY_LIMIT;
    use axum::body::to_bytes;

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
        use tokio::{net::TcpListener, sync::Notify, task::JoinSet};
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
        crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
        crate::units::custom_provider_readiness::ensure_schema(&storage.pool).await?;
        sqlx::raw_sql(&format!(
            r#"
            INSERT INTO projects (id,org_id,created_by,name,model_scope,created_at,updated_at)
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
            INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt",org_id,project_id)
            VALUES ('selector-owner-thread','{PROJECT}','','{{"factorySessionId":"selector-owner-session","currentModelId":"openai/owner-default","factoryModelSelection":{{"kind":"pack","packId":"owner-pack"}}}}',now(),now(),'local','{PROJECT}');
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

        let runtime = crate::units::DispatchRuntime::new(
            storage.pool.clone(),
            tokio::sync::watch::channel(false).1,
        );
        let stop = runtime.controller_shutdown();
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
                .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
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
                    .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"modelId":"legacy-bare-model"}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bare: Value = sqlx::query_scalar(
            "SELECT metadata FROM scarlett_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(bare["currentModelId"], "legacy-bare-model");
        sqlx::query(
            r#"UPDATE scarlett_threads SET metadata=metadata || '{"currentModelId":"openai/owner-default","factoryModelSelection":{"kind":"pack","packId":"owner-pack"}}'::jsonb WHERE id='selector-owner-thread'"#,
        )
        .execute(&storage.pool)
        .await?;

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/agent-controller/code/sessions/selector-owner-session/model")
                    .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"modelId":"opencode/o4-mini"}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let rejected: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), BODY_LIMIT).await?)?;
        assert_eq!(rejected["error"], "unsupported_chat_route");
        assert_eq!(
            rejected["message"],
            crate::units::model_chat_route::UNSUPPORTED_ROUTE_REASON
        );
        let unchanged: Value = sqlx::query_scalar(
            "SELECT metadata FROM scarlett_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(unchanged["currentModelId"], "openai/owner-default");
        assert_eq!(
            unchanged["factoryModelSelection"],
            json!({"kind":"pack","packId":"owner-pack"})
        );

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/agent-controller/code/sessions/selector-owner-session/model")
                    .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"modelId":"turn-oracle-provider/alpha"}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let metadata: Value = sqlx::query_scalar(
            "SELECT metadata FROM scarlett_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(metadata["currentModelId"], "turn-oracle-provider/alpha");
        assert_eq!(metadata["factoryModelSelection"], json!({"kind":"model"}));

        let response = app.clone().oneshot(
            Request::put("/web/config/session-model")
                .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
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
            "SELECT metadata FROM scarlett_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(metadata["currentModelId"], "turn-oracle-provider/alpha");
        assert_eq!(metadata["factoryModelSelection"], json!({"kind":"model"}));

        sqlx::query(
            r#"UPDATE scarlett_threads SET metadata=metadata || '{"currentModelId":"opencode/o4-mini","factoryModelSelection":{"kind":"model"}}'::jsonb WHERE id='selector-owner-thread'"#,
        )
        .execute(&storage.pool)
        .await?;
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/agent-controller/code/sessions")
                    .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "sessionId":"selector-owner-session",
                            "resourceId":PROJECT,
                            "threadId":"selector-owner-thread"
                        })
                        .to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(
                Request::post(
                    "/api/agent-controller/code/sessions/selector-owner-session/messages",
                )
                .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"message":"Say pong."}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let rejected: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), BODY_LIMIT).await?)?;
        assert_eq!(rejected["error"], "unsupported_chat_route");
        assert_eq!(
            rejected["message"],
            crate::units::model_chat_route::UNSUPPORTED_ROUTE_REASON
        );
        sqlx::query(
            r#"UPDATE scarlett_threads SET metadata=metadata || '{"currentModelId":"turn-oracle-provider/alpha","factoryModelSelection":{"kind":"model"}}'::jsonb WHERE id='selector-owner-thread'"#,
        )
        .execute(&storage.pool)
        .await?;
        let response = app
            .clone()
            .oneshot(
                Request::post(
                    "/api/agent-controller/code/sessions/selector-owner-session/messages",
                )
                .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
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
                    "SELECT count(*) FROM scarlett_messages WHERE thread_id='selector-owner-thread' AND role='assistant' AND content::text LIKE '%pong%'",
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
        // An unknown custom provider is rejected with 400 and leaves the stored model untouched.
        sqlx::query(
            r#"UPDATE scarlett_threads SET metadata=metadata || '{"currentModelId":"turn-oracle-provider/alpha","factoryModelSelection":{"kind":"model"}}'::jsonb WHERE id='selector-owner-thread'"#,
        )
        .execute(&storage.pool)
        .await?;
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/agent-controller/code/sessions/selector-owner-session/model")
                    .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"modelId":"no-such-provider/gamma"}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let rejected: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), BODY_LIMIT).await?)?;
        assert_eq!(rejected["error"], "unsupported_chat_route");
        assert_eq!(
            rejected["message"],
            crate::units::model_chat_route::INVALID_CUSTOM_ROUTE_REASON
        );
        let unchanged: Value = sqlx::query_scalar(
            "SELECT metadata FROM scarlett_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(unchanged["currentModelId"], "turn-oracle-provider/alpha");

        // A saved custom provider with an empty models list still accepts any model id.
        sqlx::query(
            "INSERT INTO user_custom_providers (id,org_id,user_id,created_by,provider_id,name,url,api_key,auth_scheme,headers,models,created_at,updated_at) VALUES ($1::uuid,'local','selector-user','selector-user','empty-oracle-provider','Empty Oracle','http://empty.invalid/v1',$2,'bearer',$3,'[]'::jsonb,now(),now())",
        )
        .bind("ad100000-0000-4000-8000-000000000008")
        .bind(storage.sandbox_env_key.encrypt("empty-oracle-key")?)
        .bind(storage.sandbox_env_key.encrypt(&json!([]))?)
        .execute(&storage.pool)
        .await?;
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/agent-controller/code/sessions/selector-owner-session/model")
                    .extension(crate::connection_metadata::loopback())
                .header("x-scarlett-project", PROJECT)
                .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"modelId":"empty-oracle-provider/anything"}"#,
                    ))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let updated: Value = sqlx::query_scalar(
            "SELECT metadata FROM scarlett_threads WHERE id='selector-owner-thread'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(updated["currentModelId"], "empty-oracle-provider/anything");

        stop.send(true)?;
        provider_server.abort_all();
        Ok(())
    }
}
