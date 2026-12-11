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
    use super::*;
    use crate::units::factory_mastra_api_agent_controller::BODY_LIMIT;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request},
    };

    const PIN: &[u8] = include_bytes!("rust-controller-model-select-glm-original.json");

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: crate::units::IntegrationReadiness::new(
                sqlx::PgPool::connect_lazy(
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                )
                .expect("lazy pool"),
                crate::units::SandboxEnvKey::from_config(
                    "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
                )
                .expect("synthetic key"),
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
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
    #[ignore = "needs the disposable lab started by replay-controller-model-select.sh"]
    async fn model_select_matches_pinned_capture() {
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
