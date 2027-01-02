use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tower::ServiceExt as _;

const INTEGRATIONS: &[&str] = &["gitlab"];
const WEBHOOK_SECRET: &str = "native-intake-retry-fixture-token";
const DELIVERY_ID: &str = "native-intake-retry-delivery-1";
const REPOSITORY_PATH: &str = "octo/repo";
const MAX_RESPONSE_BYTES: usize = 65_536;
const REQUEST_LIMIT: Duration = Duration::from_secs(5);

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[path = "../gitlab/gitlab-review-intake-tests.rs"]
mod reviews;

struct Mounted {
    router: Router,
    pool: PgPool,
    _db: ReplayDb,
    _requester: LocalRequester,
    project: String,
}

struct LocalRequester {
    host: String,
    api_url: String,
    request_count: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for LocalRequester {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn requester_user(State(calls): State<Arc<AtomicUsize>>) -> Json<Value> {
    calls.fetch_add(1, Ordering::SeqCst);
    Json(json!({"username":"factory"}))
}

async fn requester_members(State(calls): State<Arc<AtomicUsize>>) -> Json<Value> {
    calls.fetch_add(1, Ordering::SeqCst);
    Json(json!([{"username":"maintainer","access_level":40}]))
}

async fn requester_issue(State(calls): State<Arc<AtomicUsize>>) -> Json<Value> {
    calls.fetch_add(1, Ordering::SeqCst);
    Json(json!({"author":{"username":"alice"}}))
}

async fn local_requester() -> TestResult<LocalRequester> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = listener.local_addr()?.to_string();
    let api_url = format!("http://{host}");
    let request_count = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route("/api/v4/user", get(requester_user))
        .route(
            "/api/v4/projects/{project}/members/all",
            get(requester_members),
        )
        .route(
            "/api/v4/projects/{project}/issues/{iid}",
            get(requester_issue),
        )
        .with_state(Arc::clone(&request_count));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(LocalRequester {
        host,
        api_url,
        request_count,
        task,
    })
}

async fn mounted() -> TestResult<Mounted> {
    let requester = local_requester().await?;
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.integrations = INTEGRATIONS;
    storage.native_features = true;
    storage.gitlab_webhook_secret = WEBHOOK_SECRET.to_owned();
    storage.gitlab = Some(Arc::new(crate::units::gitlab::DirectGitLab::new(
        &requester.api_url,
        "fixture",
    )?));
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(pool.clone(), shutdown_rx),
    );
    let response = request(
        &router,
        Method::POST,
        "/web/factory/projects",
        json!({"name":"Native GitLab intake retry"}).to_string(),
        &[],
    )
    .await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response_json(response).await?;
    let project = body["project"]["id"]
        .as_str()
        .ok_or("created project ID missing")?
        .to_owned();

    crate::units::intake_init::ensure_schema(&pool)
        .await
        .map_err(|e| -> Box<dyn std::error::Error> { e })?;
    link_gitlab_repository(&pool, &project, &requester.host).await?;
    install_fail_once_trigger(&pool).await?;

    Ok(Mounted {
        router,
        pool,
        _db: db,
        _requester: requester,
        project,
    })
}

async fn link_gitlab_repository(pool: &PgPool, project: &str, host: &str) -> TestResult {
    let source_id =
        scarlett_core::contracts::gitlab_reference::encode_canonical_source_id(host, "99");
    let config = json!({"gitlab":{"enabled":true,"sourceIds":[source_id]}});
    sqlx::query(
        "INSERT INTO source_control_installations \
         (id,integration_id,org_id,connected_by_user_id,external_id,account_name,account_type,provider_metadata,created_at) \
         VALUES ('f4100000-0000-4000-8000-000000000001','gitlab','local','local','99','octo','Group',$1::jsonb,now())",
    )
    .bind(json!({"host":host}).to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_repositories \
         (id,installation_id,external_id,slug,provider_metadata,created_at,updated_at) \
         VALUES ('f4200000-0000-4000-8000-000000000001','f4100000-0000-4000-8000-000000000001','99',$1,'{}',now(),now())",
    )
    .bind(REPOSITORY_PATH)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at) \
         VALUES ('f4300000-0000-4000-8000-000000000001',$1,'gitlab','f4100000-0000-4000-8000-000000000001','local',now())",
    )
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id,connection_id,repository_id,created_at,updated_at) \
         VALUES ('f4400000-0000-4000-8000-000000000001','f4300000-0000-4000-8000-000000000001','f4200000-0000-4000-8000-000000000001',now(),now())",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_org_settings (id,org_id,config,created_at,updated_at) \
         VALUES ('f4500000-0000-4000-8000-000000000001','local',$1::jsonb,now(),now()) \
         ON CONFLICT (org_id) DO UPDATE SET config=EXCLUDED.config, updated_at=EXCLUDED.updated_at",
    )
    .bind(config.to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_source_subscriptions \
         (id,org_id,integration_id,source_id,factory_project_id,created_at,updated_at) \
         VALUES ('f4600000-0000-4000-8000-000000000001','local','gitlab',$1,$2,now(),now())",
    )
    .bind(source_id)
    .bind(project)
    .execute(pool)
    .await?;
    Ok(())
}

async fn install_fail_once_trigger(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        "CREATE SEQUENCE public.native_intake_retry_attempt; \
         CREATE FUNCTION public.native_intake_retry_fail_once() RETURNS trigger \
         LANGUAGE plpgsql AS $$ BEGIN \
           IF nextval('public.native_intake_retry_attempt') = 1 THEN \
             RAISE EXCEPTION 'transient intake filing fixture failure'; \
           END IF; \
           RETURN NEW; \
         END $$; \
         CREATE TRIGGER native_intake_retry_fail_once \
         BEFORE INSERT ON public.factory_work_items \
         FOR EACH ROW EXECUTE FUNCTION public.native_intake_retry_fail_once();",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: String,
    headers: &[(&str, &str)],
) -> TestResult<axum::response::Response> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::from(body))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn response_json(response: axum::response::Response) -> TestResult<Value> {
    let bytes = timeout(
        REQUEST_LIMIT,
        to_bytes(response.into_body(), MAX_RESPONSE_BYTES),
    )
    .await??;
    Ok(serde_json::from_slice(&bytes)?)
}

const ISSUE_ARRIVAL_PAYLOAD: &str = r#"{
  "object_kind": "issue",
  "user": { "username": "alice" },
  "project": {
    "id": 99,
    "path": "repo",
    "path_with_namespace": "octo/repo",
    "web_url": "https://gitlab.example/octo/repo"
  },
  "object_attributes": {
    "id": 3,
    "iid": 7,
    "action": "open",
    "state": "opened",
    "title": "oracle issue",
    "description": "fixture issue",
    "url": "https://gitlab.example/octo/repo/-/issues/7",
    "created_at": "2026-01-01T00:00:00Z",
    "updated_at": "2026-01-02T00:00:00Z"
  }
}"#;

fn webhook_request_body(requester: &LocalRequester) -> TestResult<String> {
    let mut payload: Value = serde_json::from_str(ISSUE_ARRIVAL_PAYLOAD)?;
    payload["project"]["web_url"] = json!(format!("http://{}/{REPOSITORY_PATH}", requester.host));
    payload["object_attributes"]["url"] = json!(format!(
        "http://{}/{REPOSITORY_PATH}/-/issues/7",
        requester.host
    ));
    Ok(payload.to_string())
}

async fn send_delivery(router: &Router, body: &str) -> TestResult<axum::response::Response> {
    request(
        router,
        Method::POST,
        "/web/gitlab/webhook",
        body.to_owned(),
        &[
            ("x-gitlab-event", "Issue Hook"),
            ("x-gitlab-token", WEBHOOK_SECRET),
            ("webhook-id", DELIVERY_ID),
        ],
    )
    .await
}

async fn intake_snapshot(pool: &PgPool, project: &str) -> TestResult<Value> {
    let ingress: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let identities: Vec<String> = sqlx::query_scalar(
        "SELECT identity FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1 ORDER BY identity",
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    let evaluations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_evaluations e \
         JOIN factory_rule_ingress i ON i.id::text=e.ingress_id \
         WHERE i.org_id='local' AND i.factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let deferred: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let items: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_work_items WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let cards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_items WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let sources: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_work_item_sources WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    Ok(
        json!({"ingress":ingress,"identities":identities,"evaluations":evaluations,"decisions":decisions,"deferred":deferred,"items":items,"cards":cards,"sources":sources}),
    )
}

#[tokio::test]
async fn native_gitlab_intake_retry_accepts_same_delivery_once() -> TestResult {
    let mounted = mounted().await?;
    let body = webhook_request_body(&mounted._requester)?;
    assert_eq!(mounted._requester.request_count.load(Ordering::SeqCst), 0);
    let failed = send_delivery(&mounted.router, &body).await?;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response_json(failed).await?,
        json!({"error":"internal_error","message":"GitLab webhook routing failed"})
    );
    assert!(mounted._requester.request_count.load(Ordering::SeqCst) > 0);
    let after_failure = mounted._requester.request_count.load(Ordering::SeqCst);
    assert_eq!(
        intake_snapshot(&mounted.pool, &mounted.project).await?,
        json!({"ingress":0,"identities":[],"evaluations":0,"decisions":0,"deferred":0,"items":0,"cards":0,"sources":0}),
        "a failed filing must roll back the delivery identity and all intake effects"
    );

    let retried = send_delivery(&mounted.router, &body).await?;
    assert_eq!(retried.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(retried).await?, json!({"ok":true}));
    assert!(mounted._requester.request_count.load(Ordering::SeqCst) > after_failure);
    let committed = intake_snapshot(&mounted.pool, &mounted.project).await?;
    // main files the arrival through two intake identities: the delivery identity
    // recorded by record_evaluation, plus the per-card decision identity written by
    // insert_receipt. The card id is generated, so read it back to build the
    // expected sorted identity list.
    let card_id: String = sqlx::query_scalar(
        "SELECT id::text FROM factory_board_items WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(&mounted.project)
    .fetch_one(&mounted.pool)
    .await?;
    let mut expected_identities = vec![
        format!("decision:gitlab:99:{DELIVERY_ID}:issue-intake:{card_id}:initial-entry"),
        format!("gitlab:99:{DELIVERY_ID}"),
    ];
    expected_identities.sort();
    assert_eq!(
        committed,
        json!({"ingress":2,"identities":expected_identities,"evaluations":2,"decisions":1,"deferred":1,"items":1,"cards":1,"sources":1}),
        "retrying after the transient storage failure must file one linked card"
    );
    let duplicate = send_delivery(&mounted.router, &body).await?;
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(duplicate).await?, json!({"ok":true}));
    // main resolves the actor on every delivery (members lookup) but caches the
    // current-username probe, and the issue author is fetched as a project issue
    // list that the loopback requester does not route, so each delivery after the
    // first adds exactly one request: 2 (first) + 1 + 1 = 4.
    assert_eq!(mounted._requester.request_count.load(Ordering::SeqCst), 4);
    assert_eq!(
        intake_snapshot(&mounted.pool, &mounted.project).await?,
        committed,
        "redelivery of an already accepted webhook must not repeat intake effects"
    );
    let attempts: i64 = sqlx::query_scalar("SELECT last_value FROM native_intake_retry_attempt")
        .fetch_one(&mounted.pool)
        .await?;
    assert_eq!(attempts, 2, "duplicate delivery must not re-file the item");
    Ok(())
}
