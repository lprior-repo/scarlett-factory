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
    units::{self, factory_mastra_api_agent_controller::test_support::storage_at},
};

const READ: &str = "/web/config/om";
const WRITE: &str = "/web/config/om/observe-attachments";
const FACTORY: &str = "00000000-0000-4000-8000-000000000067";
const FACTORY_OWNER: &str = "factory-project:00000000-0000-4000-8000-000000000067";
const BUILD_EFFECTIVE: &str = "openai/gpt-6-luna";
const FACTORY_EFFECTIVE: &str = "anthropic/claude-haiku-4-5";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Row = (String, String, Option<Value>, Option<i32>);

struct Fixture {
    router: Router,
    pool: PgPool,
    _shutdown: watch::Sender<bool>,
    _db: ReplayDb,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage = storage_at(&db.url());
        storage.native_features = true;
        storage.catalog_state = CatalogState::Uncredentialed;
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
        let actual = self.send(Method::PUT, WRITE, &body.to_string()).await?;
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
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn rows(&self) -> TestResult<Vec<Row>> {
        Ok(sqlx::query_as(
            "SELECT org_id, user_id, observe_attachments, observation_threshold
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
    ("local".to_owned(), owner.to_owned(), value, threshold)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_write_reads_back_exact_personal_and_factory_rows() -> TestResult {
    let fixture = Fixture::start().await?;
    sqlx::query(
        "INSERT INTO public.factory_projects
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_model_and_shared_local_provider_affect_projection_not_row_address() -> TestResult {
    let fixture = Fixture::start().await?;
    fixture
        .read(READ, offline(json!("auto"), BUILD_EFFECTIVE, 30_000))
        .await?;
    sqlx::query(
        "INSERT INTO public.custom_providers
         (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', 'local', 'offline-provider', 'Offline',
                 'http://127.0.0.1:9/not-called', '[\"synthetic\"]'::jsonb, now(), now())",
    )
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.factory_projects
         (id, org_id, created_by, name, model_scope, default_model_id, created_at, updated_at)
         VALUES ($1::uuid, 'local', 'local', 'User scoped', 'user', 'offline-provider/synthetic', now(), now())",
    )
    .bind(FACTORY)
    .execute(&fixture.pool)
    .await?;
    let (status, created) = fixture
        .send(
            Method::POST,
            "/api/agent-controller/code/sessions",
            r#"{"sessionId":"om-live","resourceId":"local"}"#,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let thread = created["threadId"].as_str().expect("live thread id");
    sqlx::query(
        r#"UPDATE public.mastra_threads SET metadata = metadata || '{"currentModelId":"deepseek/deepseek-v4-pro"}'::jsonb WHERE id = $1"#,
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
            "value must be 'auto', true, or false",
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
