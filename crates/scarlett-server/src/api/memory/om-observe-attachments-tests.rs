use std::{error::Error, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use crate::{
    catalog_environment::CatalogState,
    units::{self, agent_controller::test_support::storage_at},
};

const READ: &str = "/web/config/om";
const WRITE: &str = "/web/config/om/observe-attachments";
const THRESHOLDS: &str = "/web/config/om/thresholds";
const OBSERVER_MODEL: &str = "/web/config/om/observer/model";
const REFLECTOR_MODEL: &str = "/web/config/om/reflector/model";
const FACTORY: &str = "00000000-0000-4000-8000-000000000067";
const FACTORY_OWNER: &str = "factory-project:00000000-0000-4000-8000-000000000067";
const BUILD_EFFECTIVE: &str = "openai/gpt-6-luna";
const FACTORY_EFFECTIVE: &str = "anthropic/claude-haiku-4-5";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[derive(Debug, PartialEq, Clone, sqlx::FromRow)]
struct Row {
    org_id: String,
    user_id: String,
    observe_attachments: Option<Value>,
    observation_threshold: Option<i32>,
    reflection_threshold: Option<i32>,
    observer_model_id: Option<String>,
    reflector_model_id: Option<String>,
}

struct Fixture {
    router: Router,
    pool: PgPool,
    _shutdown: watch::Sender<bool>,
    _db: ReplayDb,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        Self::start_with_catalog_state(CatalogState::Uncredentialed).await
    }

    async fn start_with_catalog_state(catalog_state: CatalogState) -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage = storage_at(&db.url());
        storage.integrations = &["github"];
        storage.native_features = true;
        storage.catalog_state = catalog_state;
        storage.cold_model_catalog = false;
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let pool = storage.pool.clone();
        let providers = Arc::new(units::CustomProviders::new(
            pool.clone(),
            storage.sandbox_env_key.clone(),
            false,
        ));
        let (shutdown, receiver) = watch::channel(false);
        let mut runtime = units::DispatchRuntime::new(pool.clone(), receiver);
        Arc::get_mut(&mut runtime.registry)
            .expect("registry not yet shared")
            .build_model = "openai/gpt-5.6-sol".to_owned();
        let router = units::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            units::Original::Disabled,
            runtime,
        )
        .layer(axum::Extension(providers));
        Ok(Self {
            router,
            pool,
            _shutdown: shutdown,
            _db: db,
        })
    }

    async fn read(&self, path: &str, expected: Value) -> TestResult {
        let actual = self.send(Method::GET, path, "").await?;
        assert_eq!(actual, (StatusCode::OK, json!({"config":expected})));
        Ok(())
    }

    async fn write(&self, body: Value, expected: Value) -> TestResult {
        self.write_at(WRITE, body, expected).await
    }

    async fn write_at(&self, path: &str, body: Value, expected: Value) -> TestResult {
        let actual = self.send(Method::PUT, path, &body.to_string()).await?;
        assert_eq!(
            actual,
            (StatusCode::OK, json!({"ok":true,"config":expected}))
        );
        Ok(())
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: &str,
    ) -> TestResult<(StatusCode, Value)> {
        self.send_from(method, path, body, "localhost", "http://localhost")
            .await
    }

    async fn send_from(
        &self,
        method: Method,
        path: &str,
        body: &str,
        host: &str,
        origin: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json");
        let request = if path == "/api/agent-controller/code/sessions" {
            request.header("x-scarlett-project", FACTORY)
        } else {
            request
        };
        let request = request.body(Body::from(body.to_owned()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn rows(&self) -> TestResult<Vec<Row>> {
        Ok(sqlx::query_as(
            "SELECT org_id, user_id, observe_attachments, observation_threshold,
                    reflection_threshold, observer_model_id, reflector_model_id
             FROM public.memory_settings ORDER BY org_id, user_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

fn config(value: Value, effective: &str, source: &str, status: &str, threshold: i32) -> Value {
    let role = json!({
        "model":"auto", "effectiveModelId":effective,
        "effectiveModelSource":source, "providerStatus":status
    });
    json!({
        "observer":role, "reflector":role,
        "observerModelId":effective, "reflectorModelId":effective,
        "observationThreshold":threshold, "reflectionThreshold":40000,
        "observeAttachments":value
    })
}

fn offline(value: Value, effective: &str, threshold: i32) -> Value {
    config(
        value,
        effective,
        "configured-default",
        "unavailable",
        threshold,
    )
}

fn row(owner: &str, value: Option<Value>, threshold: Option<i32>) -> Row {
    Row {
        org_id: "local".to_owned(),
        user_id: owner.to_owned(),
        observe_attachments: value,
        observation_threshold: threshold,
        reflection_threshold: None,
        observer_model_id: None,
        reflector_model_id: None,
    }
}

async fn seed_scopes(fixture: &Fixture) -> TestResult {
    sqlx::query(
        "INSERT INTO public.projects
           (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at)
         VALUES ($1::uuid, 'local', 'local', 'Offline Factory', 'factory', 'anthropic/claude-sonnet-4-6', now(), now())",
    )
    .bind(FACTORY)
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_settings (id, org_id, user_id, observation_threshold, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', 'local', 34678, now(), now())",
    )
    .execute(&fixture.pool)
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_write_reads_back_exact_personal_and_factory_rows() -> TestResult {
    let fixture = Fixture::start().await?;
    seed_scopes(&fixture).await?;
    let factory_read = format!("{READ}?factoryId={FACTORY}");
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 34_678))
        .await?;
    fixture
        .read(
            &factory_read,
            offline(json!("auto"), FACTORY_EFFECTIVE, 30_000),
        )
        .await?;

    let personal_true = offline(json!(true), BUILD_EFFECTIVE, 34_678);
    let factory_false = offline(json!(false), FACTORY_EFFECTIVE, 30_000);
    fixture
        .write(json!({"value":true}), personal_true.clone())
        .await?;
    fixture
        .write(
            json!({"factoryId":FACTORY,"value":false}),
            factory_false.clone(),
        )
        .await?;
    fixture.read(READ, personal_true).await?;
    fixture.read(&factory_read, factory_false.clone()).await?;
    let factory_row = row(FACTORY_OWNER, Some(json!(false)), None);
    assert_eq!(
        fixture.rows().await?,
        vec![
            factory_row.clone(),
            row("local", Some(json!(true)), Some(34_678))
        ],
    );

    let personal_auto = offline(json!("auto"), BUILD_EFFECTIVE, 34_678);
    fixture
        .write(json!({"value":"auto"}), personal_auto.clone())
        .await?;
    fixture.read(READ, personal_auto).await?;
    fixture.read(&factory_read, factory_false).await?;
    assert_eq!(
        fixture.rows().await?,
        vec![factory_row, row("local", Some(json!("auto")), Some(34_678))],
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mime_list_round_trips_and_survives_a_threshold_save() -> TestResult {
    let fixture = Fixture::start().await?;
    seed_scopes(&fixture).await?;
    let patterns = json!(["image/*", "application/pdf"]);
    let listed = offline(patterns.clone(), BUILD_EFFECTIVE, 34_678);
    fixture
        .write(json!({"value":patterns.clone()}), listed.clone())
        .await?;
    fixture.read(READ, listed).await?;
    assert_eq!(
        fixture.rows().await?,
        vec![row("local", Some(patterns.clone()), Some(34_678))],
    );

    let mut thresholded = offline(patterns.clone(), BUILD_EFFECTIVE, 37_000);
    thresholded["reflectionThreshold"] = json!(40000);
    fixture
        .write_at(
            THRESHOLDS,
            json!({"observationThreshold":37000,"reflectionThreshold":40000}),
            thresholded.clone(),
        )
        .await?;
    fixture.read(READ, thresholded).await?;
    assert_eq!(
        fixture.rows().await?,
        vec![Row {
            observation_threshold: Some(37_000),
            reflection_threshold: Some(40_000),
            ..row("local", Some(patterns), Some(37_000))
        }],
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_session_and_missing_project_do_not_require_tenant_policy() -> TestResult {
    let fixture = Fixture::start().await?;
    fixture
        .write(
            json!({"value":true,"sessionId":"not-running"}),
            offline(json!(true), BUILD_EFFECTIVE, 30_000),
        )
        .await?;
    fixture
        .write(
            json!({"value":false,"resourceId":"only-resource"}),
            offline(json!(false), BUILD_EFFECTIVE, 30_000),
        )
        .await?;
    let read = format!("{READ}?sessionId=not-running&threadId=missing");
    fixture
        .read(&read, offline(json!(false), BUILD_EFFECTIVE, 30_000))
        .await?;

    let no_project = "00000000-0000-4000-8000-000000000000";
    let default_om = std::env::var_os("DEFAULT_OM_MODEL_ID").map_or_else(
        || "google/gemini-3.5-flash".to_owned(),
        |value| value.to_string_lossy().into_owned(),
    );
    let expected = offline(json!(true), &default_om, 30_000);
    fixture
        .write(
            json!({"value":true,"factoryId":no_project,"sessionId":" not-running ","threadId":" missing "}),
            expected.clone(),
        )
        .await?;
    fixture
        .read(&format!("{READ}?factoryId={no_project}"), expected)
        .await?;
    assert_eq!(
        fixture.rows().await?,
        vec![
            row(
                "factory-project:00000000-0000-4000-8000-000000000000",
                Some(json!(true)),
                None,
            ),
            row("local", Some(json!(false)), None),
        ],
    );
    Ok(())
}

async fn seed_custom_provider(fixture: &Fixture) -> TestResult {
    sqlx::query(
        "INSERT INTO public.custom_providers
         (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', 'local', 'offline-provider', 'Offline',
                 'http://127.0.0.1:9/not-called', '[\"synthetic\"]'::jsonb, now(), now())",
    )
    .execute(&fixture.pool)
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_model_and_shared_local_provider_affect_projection_not_row_address() -> TestResult {
    let fixture = Fixture::start().await?;
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 30_000))
        .await?;
    seed_custom_provider(&fixture).await?;
    sqlx::query(
        "INSERT INTO public.projects
         (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at)
         VALUES ($1::uuid, 'local', 'local', 'User scoped', 'user', 'offline-provider/synthetic', now(), now())",
    )
    .bind(FACTORY)
    .execute(&fixture.pool)
    .await?;
    sqlx::raw_sql(include_str!("../../../tests/fixtures/sql/controller-draft-project-fixtures.sql"))
        .execute(&fixture.pool).await?;
    sqlx::query("UPDATE factory_project_source_control_connections SET factory_project_id=$1 WHERE id='5c000000-0000-4000-8000-0000000000d1'")
        .bind(FACTORY).execute(&fixture.pool).await?;
    let (status, created) = fixture
        .send(
            Method::POST,
            "/api/agent-controller/code/sessions",
            &json!({"sessionId":"om-live","resourceId":"local","factoryProjectId":FACTORY}).to_string(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let thread = created["threadId"].as_str().expect("live thread id");
    sqlx::query(
        r#"UPDATE public.scarlett_threads SET metadata = metadata || '{"currentModelId":"deepseek/deepseek-v4-pro"}'::jsonb WHERE id = $1"#,
    )
    .bind(thread)
    .execute(&fixture.pool)
    .await?;

    let live = config(
        json!(true),
        "deepseek/deepseek-v4-flash",
        "live-session",
        "unavailable",
        30_000,
    );
    fixture
        .write(
            json!({"sessionId":"om-live","factoryId":FACTORY,"value":true}),
            live.clone(),
        )
        .await?;
    fixture
        .read(
            &format!("{READ}?factoryId={FACTORY}&sessionId=om-live"),
            live,
        )
        .await?;
    let configured = config(
        json!(false),
        "offline-provider/synthetic",
        "configured-default",
        "available",
        30_000,
    );
    fixture
        .write(
            json!({"factoryId":FACTORY,"value":false}),
            configured.clone(),
        )
        .await?;
    fixture
        .read(&format!("{READ}?factoryId={FACTORY}"), configured)
        .await?;
    assert_eq!(
        fixture.rows().await?,
        vec![row(FACTORY_OWNER, Some(json!(false)), None)],
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_session_and_nonlocal_requests_leave_settings_untouched() -> TestResult {
    let fixture = Fixture::start().await?;
    for (raw, error) in [
        ("{not json", "Invalid JSON body"),
        (
            r#"{"value":"maybe"}"#,
            "value must be 'auto', true, false, or an array of MIME patterns",
        ),
        (
            r#"{"value":["image/*",3]}"#,
            "value must be 'auto', true, false, or an array of MIME patterns",
        ),
        (
            r#"{"value":true,"threadId":"thread-only"}"#,
            "invalid_session_context",
        ),
        (
            r#"{"value":true,"sessionId":"  ","threadId":"t"}"#,
            "invalid_session_context",
        ),
        (
            r#"{"value":true,"sessionId":"s","threadId":"  "}"#,
            "invalid_session_context",
        ),
        (
            r#"{"value":true,"sessionId":"s","threadId":"t","resourceId":" "}"#,
            "invalid_session_context",
        ),
    ] {
        assert_eq!(
            fixture.send(Method::PUT, WRITE, raw).await?,
            (StatusCode::BAD_REQUEST, json!({"error":error})),
            "{raw}",
        );
    }
    for (host, origin) in [
        ("external.invalid", "http://localhost"),
        ("localhost", "https://external.invalid"),
    ] {
        assert_eq!(
            fixture
                .send_from(Method::PUT, WRITE, r#"{"value":true}"#, host, origin)
                .await?,
            (StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"})),
            "{host} / {origin}",
        );
    }
    assert_eq!(
        fixture
            .send(Method::GET, &format!("{READ}?threadId=thread-only"), "")
            .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_session_context"})
        ),
    );
    assert!(fixture.rows().await?.is_empty());
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 30_000))
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_thresholds_round_and_patch_only_the_selected_scope() -> TestResult {
    let fixture = Fixture::start().await?;
    seed_scopes(&fixture).await?;
    let factory_read = format!("{READ}?factoryId={FACTORY}");
    let personal = row("local", None, Some(34_678));
    assert_eq!(fixture.rows().await?, vec![personal.clone()]);

    let mut factory_config = offline(json!("auto"), FACTORY_EFFECTIVE, 37_001);
    factory_config["reflectionThreshold"] = json!(1500);
    fixture
        .write_at(
            THRESHOLDS,
            json!({"factoryId":FACTORY,"observationThreshold":37000.6,"reflectionThreshold":1500.4}),
            factory_config.clone(),
        )
        .await?;
    fixture.read(&factory_read, factory_config.clone()).await?;
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 34_678))
        .await?;
    let mut factory = Row {
        reflection_threshold: Some(1500),
        ..row(FACTORY_OWNER, None, Some(37_001))
    };
    assert_eq!(fixture.rows().await?, vec![factory.clone(), personal]);

    factory_config["observeAttachments"] = json!(false);
    fixture
        .write(
            json!({"factoryId":FACTORY,"value":false}),
            factory_config.clone(),
        )
        .await?;
    factory_config["observationThreshold"] = json!(2001);
    fixture
        .write_at(
            THRESHOLDS,
            json!({"factoryId":FACTORY,"observationThreshold":2000.5}),
            factory_config.clone(),
        )
        .await?;
    let personal_config = offline(json!("auto"), BUILD_EFFECTIVE, 42_001);
    fixture
        .write_at(
            THRESHOLDS,
            json!({"observationThreshold":42000.5}),
            personal_config.clone(),
        )
        .await?;
    fixture.read(READ, personal_config).await?;
    fixture.read(&factory_read, factory_config).await?;
    factory.observation_threshold = Some(2001);
    factory.observe_attachments = Some(json!(false));
    assert_eq!(
        fixture.rows().await?,
        vec![factory, row("local", None, Some(42_001))],
    );
    Ok(())
}

fn set_explicit(config: &mut Value, role: &str, model: &str, status: &str) {
    config[role] = json!({
        "model":model, "effectiveModelId":model,
        "effectiveModelSource":"explicit", "providerStatus":status,
    });
    config[format!("{role}ModelId")] = json!(model);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_role_models_use_provider_policy_and_clear_only_the_selected_role() -> TestResult {
    let fixture = Fixture::start().await?;
    seed_scopes(&fixture).await?;
    seed_custom_provider(&fixture).await?;
    sqlx::query(
        "INSERT INTO public.memory_settings
           (id, org_id, user_id, observation_threshold, observe_attachments, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 41400, 'true'::jsonb, now(), now())",
    )
    .bind(FACTORY_OWNER)
    .execute(&fixture.pool)
    .await?;
    let factory_read = format!("{READ}?factoryId={FACTORY}");
    let auto = offline(json!(true), FACTORY_EFFECTIVE, 41_400);
    let mut expected = auto.clone();
    let reflector = "offline-provider/synthetic";
    set_explicit(&mut expected, "reflector", reflector, "available");
    fixture
        .write_at(
            REFLECTOR_MODEL,
            json!({"factoryId":FACTORY,"modelId":"  offline-provider/synthetic  "}),
            expected.clone(),
        )
        .await?;
    fixture.read(&factory_read, expected.clone()).await?;
    let mut factory = Row {
        reflector_model_id: Some(reflector.to_owned()),
        ..row(FACTORY_OWNER, Some(json!(true)), Some(41_400))
    };
    let personal = row("local", None, Some(34_678));
    assert_eq!(
        fixture.rows().await?,
        vec![factory.clone(), personal.clone()],
    );

    let observer = "anthropic/claude-x";
    set_explicit(&mut expected, "observer", observer, "unavailable");
    fixture
        .write_at(
            OBSERVER_MODEL,
            json!({"factoryId":FACTORY,"modelId":observer}),
            expected.clone(),
        )
        .await?;
    expected["reflector"] = auto["reflector"].clone();
    expected["reflectorModelId"] = auto["reflectorModelId"].clone();
    fixture
        .write_at(
            REFLECTOR_MODEL,
            json!({"factoryId":FACTORY,"modelId":" auto "}),
            expected.clone(),
        )
        .await?;
    fixture.read(&factory_read, expected).await?;
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 34_678))
        .await?;
    factory.reflector_model_id = None;
    factory.observer_model_id = Some(observer.to_owned());
    assert_eq!(fixture.rows().await?, vec![factory, personal]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_threshold_and_model_rejections_do_not_change_settings() -> TestResult {
    let fixture = Fixture::start().await?;
    seed_scopes(&fixture).await?;
    for (path, raw, error) in [
        (THRESHOLDS, "{not json", "Invalid JSON body"),
        (
            THRESHOLDS,
            r#"{"observationThreshold":2000,"reflectionThreshold":2000}"#,
            "observationThreshold must be greater than 2000 tokens",
        ),
        (
            "/web/config/om/other/model",
            r#"{"modelId":"anthropic/claude-x"}"#,
            "Unknown OM role \"other\"",
        ),
        (
            REFLECTOR_MODEL,
            r#"{"modelId":" "}"#,
            "Missing required field: modelId",
        ),
        (
            REFLECTOR_MODEL,
            r#"{"modelId":"anthropic/claude-x","threadId":"thread-only"}"#,
            "invalid_session_context",
        ),
    ] {
        assert_eq!(
            fixture.send(Method::PUT, path, raw).await?,
            (StatusCode::BAD_REQUEST, json!({"error":error})),
            "{path}: {raw}",
        );
    }
    for (path, raw) in [
        (THRESHOLDS, r#"{"observationThreshold":2100}"#),
        (REFLECTOR_MODEL, r#"{"modelId":"anthropic/claude-x"}"#),
    ] {
        assert_eq!(
            fixture
                .send_from(
                    Method::PUT,
                    path,
                    raw,
                    "localhost",
                    "https://external.invalid"
                )
                .await?,
            (StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"})),
            "{path}",
        );
    }
    assert_eq!(
        fixture.rows().await?,
        vec![row("local", None, Some(34_678))],
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_om_writes_do_not_require_a_gateway_environment_key() -> TestResult {
    let fixture = Fixture::start_with_catalog_state(CatalogState::GatewayV2NoKey).await?;
    seed_scopes(&fixture).await?;
    let factory_read = format!("{READ}?factoryId={FACTORY}");
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 34_678))
        .await?;

    let mut expected = offline(json!("auto"), FACTORY_EFFECTIVE, 37_001);
    expected["reflectionThreshold"] = json!(1500);
    fixture
        .write_at(
            THRESHOLDS,
            json!({"factoryId":FACTORY,"observationThreshold":37000.6,"reflectionThreshold":1500.4}),
            expected.clone(),
        )
        .await?;
    expected["observeAttachments"] = json!(false);
    fixture
        .write(json!({"factoryId":FACTORY,"value":false}), expected.clone())
        .await?;
    fixture.read(&factory_read, expected).await?;
    let mut factory_row = row(FACTORY_OWNER, Some(json!(false)), Some(37_001));
    factory_row.reflection_threshold = Some(1500);
    assert_eq!(
        fixture.rows().await?,
        vec![factory_row, row("local", None, Some(34_678))],
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_role_models_are_available_only_from_provider_settings() -> TestResult {
    let fixture = Fixture::start().await?;
    seed_scopes(&fixture).await?;
    seed_custom_provider(&fixture).await?;
    let factory_read = format!("{READ}?factoryId={FACTORY}");

    let unsupported = "unsupported-provider/model";
    let mut expected = offline(json!("auto"), FACTORY_EFFECTIVE, 30_000);
    set_explicit(&mut expected, "observer", unsupported, "unavailable");
    fixture
        .write_at(
            OBSERVER_MODEL,
            json!({"factoryId":FACTORY,"modelId":unsupported}),
            expected.clone(),
        )
        .await?;
    fixture.read(&factory_read, expected).await?;

    let supported = "offline-provider/synthetic";
    let mut expected = offline(json!("auto"), FACTORY_EFFECTIVE, 30_000);
    set_explicit(&mut expected, "observer", supported, "available");
    fixture
        .write_at(
            OBSERVER_MODEL,
            json!({"factoryId":FACTORY,"modelId":supported}),
            expected.clone(),
        )
        .await?;
    fixture.read(&factory_read, expected).await?;
    assert_eq!(
        fixture.rows().await?,
        vec![
            Row {
                observer_model_id: Some(supported.to_owned()),
                ..row(FACTORY_OWNER, None, None)
            },
            row("local", None, Some(34_678)),
        ],
    );
    Ok(())
}
