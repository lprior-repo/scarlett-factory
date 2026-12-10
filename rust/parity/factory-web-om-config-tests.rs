use super::*;
use axum::body::Body;
use axum::http::header;

const PIN: &str = include_str!("web-om-config-original.json");

fn storage() -> ProjectReads {
    ProjectReads {
        pool: sqlx::PgPool::connect_lazy("postgres://factory:x@127.0.0.1:1/none")
            .expect("lazy pool"),
        split_window: crate::units::SplitWindow::default(),
        integrations: &[],
        session_repository_registered: false,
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
        gitlab_webhook_secret: String::new(),
        github_app: None,
        local_factory_settings: false,
    }
}

fn pinned(name: &str) -> (u16, Value) {
    let pin: Value = serde_json::from_str(PIN).expect("pin parses");
    let case = pin["requests"]
        .as_array()
        .and_then(|cases| cases.iter().find(|case| case["name"] == name))
        .unwrap_or_else(|| panic!("pin lacks {name}"));
    (
        u16::try_from(case["status"].as_u64().expect("status")).expect("status fits"),
        case["body"].clone(),
    )
}

async fn run(
    target: Target,
    method: &str,
    path: &str,
    host: &str,
    origin: Option<&str>,
    body: &str,
) -> (u16, Value) {
    let uri = format!("http://{host}{path}");
    let mut builder = Request::builder()
        .method(method)
        .uri(&uri)
        .header(header::HOST, host)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    let request = builder
        .body(Body::from(body.to_owned()))
        .expect("request builds");
    let response = serve(&storage(), target, request).await;
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&bytes).expect("json body"))
}

#[tokio::test]
async fn put_validation_matches_the_original_before_authorization() {
    for (name, target, host, origin, body) in [
        (
            "invalid_json_role",
            Target::Model { observer: true },
            "localhost",
            None,
            "{",
        ),
        (
            "missing_model_id",
            Target::Model { observer: true },
            "localhost",
            None,
            "{}",
        ),
        (
            "blank_model_id",
            Target::Model { observer: true },
            "localhost",
            None,
            r#"{"modelId":"  "}"#,
        ),
        (
            "number_model_id",
            Target::Model { observer: true },
            "localhost",
            None,
            r#"{"modelId":5}"#,
        ),
        (
            "array_body_role",
            Target::Model { observer: true },
            "localhost",
            None,
            "[]",
        ),
        (
            "null_body_role",
            Target::Model { observer: true },
            "localhost",
            None,
            "null",
        ),
        (
            "empty_body_role",
            Target::Model { observer: true },
            "localhost",
            None,
            "",
        ),
        (
            "invalid_json_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            "{",
        ),
        (
            "empty_body_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            "",
        ),
        (
            "null_body_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            "null",
        ),
        (
            "missing_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            "{}",
        ),
        (
            "negative_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":-1}"#,
        ),
        (
            "zero_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":0}"#,
        ),
        (
            "below_minimum_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":2000}"#,
        ),
        (
            "string_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":"5000"}"#,
        ),
        (
            "array_body_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            "[]",
        ),
        (
            "string_body_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            r#""x""#,
        ),
        (
            "negative_zero",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":-0}"#,
        ),
        (
            "nan_thresholds",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":1e999}"#,
        ),
        (
            "huge_threshold",
            Target::Thresholds,
            "localhost",
            None,
            r#"{"observationThreshold":2147483648}"#,
        ),
        (
            "invalid_json_attachments",
            Target::Attachments,
            "localhost",
            None,
            "{",
        ),
        (
            "empty_body_attachments",
            Target::Attachments,
            "localhost",
            None,
            "",
        ),
        (
            "null_body_attachments",
            Target::Attachments,
            "localhost",
            None,
            "null",
        ),
        (
            "bad_attachments_value",
            Target::Attachments,
            "localhost",
            None,
            r#"{"value":"on"}"#,
        ),
        (
            "missing_attachments_value",
            Target::Attachments,
            "localhost",
            None,
            "{}",
        ),
        (
            "null_attachments_value",
            Target::Attachments,
            "localhost",
            None,
            r#"{"value":null}"#,
        ),
        (
            "numeric_attachments_value",
            Target::Attachments,
            "localhost",
            None,
            r#"{"value":5}"#,
        ),
        (
            "array_body_attachments",
            Target::Attachments,
            "localhost",
            None,
            "[]",
        ),
        (
            "string_body_attachments",
            Target::Attachments,
            "localhost",
            None,
            r#""x""#,
        ),
        (
            "number_body_attachments",
            Target::Attachments,
            "localhost",
            None,
            "5",
        ),
    ] {
        let (status, body) = run(target, "PUT", "/web/config/om/x", host, origin, body).await;

        assert_eq!(
            (status, Some(&body)),
            (pinned(name).0, Some(&pinned(name).1)),
            "{name}"
        );
    }
}

#[tokio::test]
async fn authorization_follows_validation_and_precedes_storage() {
    for (name, target, body) in [
        (
            "non_loopback_origin_invalid_json_put",
            Target::Model { observer: true },
            "{",
        ),
        (
            "non_loopback_origin_missing_model_put",
            Target::Model { observer: true },
            "{}",
        ),
        (
            "non_loopback_origin_bad_attachments_put",
            Target::Attachments,
            r#"{"value":"on"}"#,
        ),
        (
            "non_loopback_origin_bad_thresholds_put",
            Target::Thresholds,
            "{}",
        ),
    ] {
        let (status, body) = run(
            target,
            "PUT",
            "/web/config/om/x",
            "localhost",
            Some("http://example.com"),
            body,
        )
        .await;
        assert_eq!(
            (status, Some(&body)),
            (pinned(name).0, Some(&pinned(name).1)),
            "{name}"
        );
    }
    let (status, body) = run(
        Target::Read,
        "GET",
        "/web/config/om",
        "example.com",
        None,
        "",
    )
    .await;
    assert_eq!((status, body), pinned("non_loopback_origin"));
}

#[tokio::test]
async fn unknown_role_is_rejected_before_authorization() {
    let request = Request::builder()
        .method(Method::PUT)
        .uri("http://localhost/web/config/om/manager/model")
        .header(header::ORIGIN, "http://example.com")
        .body(Body::from("{}"))
        .expect("request builds");
    let response = handle(State(Original::Disabled), Extension(storage()), request).await;
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("body reads");
    assert_eq!(
        (status, serde_json::from_slice(&bytes).expect("json body")),
        pinned("unknown_role_put")
    );
}

#[test]
fn auto_model_selection_follows_the_original() {
    let providers = |names: &[&str]| {
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        auto_om_model_id("", &providers(&["google"])),
        "google/gemini-3.5-flash"
    );
    assert_eq!(
        auto_om_model_id("openai/gpt-5.6-sol", &providers(&["openai"])),
        "openai/gpt-6-luna"
    );
    assert_eq!(
        auto_om_model_id("mastracode/custom/model", &providers(&["custom"])),
        "mastracode/custom/model"
    );
    assert_eq!(
        auto_om_model_id("mastracode/openai/gpt-x", &providers(&["openai"])),
        "openai/gpt-6-luna"
    );
    assert_eq!(
        auto_om_model_id("", &providers(&[])),
        "google/gemini-3.5-flash"
    );
}

#[test]
fn role_projection_matches_pinned_bodies() {
    let pin: Value = serde_json::from_str(PIN).expect("pin parses");
    let case = |name: &str| {
        pin["requests"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|case| case["name"] == name)
            .expect("pinned")
            .clone()
    };
    let fresh = case("fresh_defaults");
    let available = Available {
        providers: Vec::new(),
        gateway: false,
    };
    let config = om_config(None, BUILD_MODE_DEFAULT_MODEL, &available);
    assert_eq!(config, fresh["body"]["config"]);
    let explicit = case("after_observer");
    let settings = Settings {
        observer_model_id: Some("synthetic/observer-a".to_owned()),
        reflector_model_id: None,
        observation_threshold: None,
        reflection_threshold: None,
        observe_attachments: None,
    };
    assert_eq!(
        om_config(Some(&settings), BUILD_MODE_DEFAULT_MODEL, &available),
        explicit["body"]["config"]
    );
}
