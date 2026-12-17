use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use axum::Json;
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
const ATTACHED_WORK_ITEM_ID: &str = "f4700000-0000-4000-8000-000000000001";
const ATTACHED_CARD_ID: &str = "f4800000-0000-4000-8000-000000000001";
const ATTACHED_DELIVERY_ID: &str = "native-gitlab-attached-update-7";
const ATTACHED_IDENTITY: &str = "gitlab:99:native-gitlab-attached-update-7";
const ATTACHED_ORIGINAL_HEAD_AT: i64 = 1_767_484_800_000;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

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
    Json(json!([]))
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
        .route("/api/v4/projects/{project}/members/all", get(requester_members))
        .route("/api/v4/projects/{project}/issues/{iid}", get(requester_issue))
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
    mounted_with_trigger(true).await
}

async fn mounted_with_trigger(fail_once: bool) -> TestResult<Mounted> {
    let requester = local_requester().await?;
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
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

    crate::units::factory_intake_init::ensure_intake_ready(&pool).await?;
    link_gitlab_repository(&pool, &project, &requester.host).await?;
    if fail_once {
        install_fail_once_trigger(&pool).await?;
    }

    Ok(Mounted {
        router,
        pool,
        _db: db,
        _requester: requester,
        project,
    })
}

async fn link_gitlab_repository(pool: &PgPool, project: &str, host: &str) -> TestResult {
    let source_id = mastra_contracts::gitlab_reference::encode_canonical_source_id(host, "99");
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

async fn seed_attached_merge_request(
    mounted: &Mounted,
    event: &mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook,
) -> TestResult {
    use factory_gitlab::gitlab_rules::route_source_keys;

    let project_id = event.payload["project"]["id"].as_number().ok_or("project ID missing")?;
    if project_id.as_i64() != Some(99) {
        return Err("unexpected GitLab attached update project ID".into());
    }
    let (_, key) = route_source_keys(&mounted._requester.host, project_id, event)
        .map_err(|error| error.to_string())?;
    let key = key.ok_or("merge request source key missing")?;
    let source_key = format!("pull-request:{key}");
    if event.payload["object_attributes"]["iid"] != 7 {
        return Err("unexpected attached merge request fixture IID".into());
    }
    crate::units::factory_intake_registry::registry_snapshot(
        &mounted.pool,
        "local",
        &mounted.project,
    )
    .await?;
    crate::units::factory_intake_bootstrap::ensure(
        &mounted.pool,
        "local",
        &mounted.project,
    )
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at)
         VALUES ($2::uuid,'local',$1,'Fixture work item',1,now(),now())",
    )
    .bind(&mounted.project)
    .bind(ATTACHED_WORK_ITEM_ID)
    .execute(&mounted.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_item_sources
         (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,
          source_key,url,key,state,labels,author,metadata,role,revision,created_at,updated_at)
         VALUES (gen_random_uuid(),'local',$1,$2,'gitlab','gitlab','issue','issue:fixture-origin',
          'gitlab:issue:fixture-origin','http://127.0.0.1/octo/repo/-/issues/3','3','open','[]',
          'alice','{}','origin',1,now(),now()),
         (gen_random_uuid(),'local',$1,$2,'gitlab','gitlab','pull-request',$3,$4,
          'http://127.0.0.1/octo/repo/-/merge_requests/7','7','open','[]','alice',
          '{\"headBranch\":\"fixture-attached-branch\",\"preserve\":true}','attached',1,now(),now())",
    )
    .bind(&mounted.project)
    .bind(ATTACHED_WORK_ITEM_ID)
    .bind(&source_key)
    .bind(&key)
    .execute(&mounted.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items
         (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,
          revision,created_by,created_at,updated_at,changed_at)
         VALUES ($3::uuid,'local',$1,$2,'work','[\"execute\"]','[]','{}',
          '{\"openPullRequestNumber\":7,\"pullRequestHeadSha\":\"1234567890123456789012345678901234567890\",\"pullRequestHeadAt\":1767484800000,\"reviewVerdict\":\"approved\"}',
          1,'local',now(),now(),now())",
    )
    .bind(&mounted.project)
    .bind(ATTACHED_WORK_ITEM_ID)
    .bind(ATTACHED_CARD_ID)
    .execute(&mounted.pool)
    .await?;
    Ok(())
}

fn attached_update_body(requester: &LocalRequester) -> TestResult<(String, String, String, Value)> {
    let mut fixture: Value = serde_json::from_str(include_str!(
        "../app/tests/fixtures/gitlab-attached-update.json"
    ))?;
    let payload = fixture
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or("GitLab attached update fixture payload missing")?;
    payload["project"]["web_url"] = json!(format!("http://{}/{REPOSITORY_PATH}", requester.host));
    payload["object_attributes"]["url"] = json!(format!(
        "http://{}/{REPOSITORY_PATH}/-/merge_requests/7",
        requester.host
    ));
    let delivery = fixture["deliveryId"]
        .as_str()
        .ok_or("GitLab attached update fixture delivery missing")?
        .to_owned();
    let identity = fixture["identity"]
        .as_str()
        .ok_or("GitLab attached update fixture identity missing")?
        .to_owned();
    if identity != ATTACHED_IDENTITY {
        return Err("unexpected GitLab attached update identity".into());
    }
    let expected = fixture.get("expected").cloned().ok_or("GitLab attached update expectation missing")?;
    if expected["receiptIdentity"] != identity {
        return Err("GitLab attached update identity and expected identity differ".into());
    }
    Ok((delivery, identity, serde_json::to_string(&fixture["payload"])?, expected))
}

async fn attached_update_snapshot(pool: &PgPool, project: &str) -> TestResult<Value> {
    let card: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('metadata',metadata,'revision',revision) FROM factory_board_items
         WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let source: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('metadata',metadata,'revision',revision,'state',state)
         FROM factory_work_item_sources WHERE org_id='local' AND factory_project_id=$1 AND role='attached'",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let ingress: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let evaluations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
         WHERE i.org_id='local' AND i.factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let board_version: Option<String> = sqlx::query_scalar(
        "SELECT version FROM factory_board_versions WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let receipt: Option<Value> = sqlx::query_scalar(
        "SELECT result FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let receipt_item: Option<String> = sqlx::query_scalar(
        "SELECT result->>'itemId' FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let receipt_revision: Option<i64> = sqlx::query_scalar(
        "SELECT (result->>'revision')::bigint FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let identities: Vec<String> = sqlx::query_scalar(
        "SELECT identity FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id=$1 ORDER BY identity",
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    Ok(json!({"card":card,"source":source,"ingress":ingress,"evaluations":evaluations,
        "decisions":decisions,"boardVersion":board_version,"receipt":receipt,"identities":identities,
        "receiptItem":receipt_item,"receiptRevision":receipt_revision}))
}

#[tokio::test]
async fn native_gitlab_attached_merge_request_update_records_head_and_receipt_once() -> TestResult {
    use mastra_contracts::gitlab_webhook_request::{GitLabWebhookHeaders, parse_gitlab_webhook};

    let mounted = mounted_with_trigger(false).await?;
    let (delivery, identity, body, expected) = attached_update_body(&mounted._requester)?;
    assert_eq!(delivery, ATTACHED_DELIVERY_ID);
    let event = parse_gitlab_webhook(
        WEBHOOK_SECRET,
        GitLabWebhookHeaders {
            event: Some("Merge Request Hook"),
            token: Some(WEBHOOK_SECRET),
            webhook_id: Some(&delivery),
            ..GitLabWebhookHeaders::default()
        },
        body.as_bytes(),
    )
    .map_err(|error| format!("{error:?}"))?;
    assert_eq!(factory_gitlab::gitlab_rules::event_name(&event), Some("mergeRequestUpdated"));
    assert_eq!(
        mastra_contracts::gitlab_rules_events::update_event_for(
            &json!({"event":"mergeRequestUpdated","item":{}}),
            event.payload.get("changes"),
        ),
        None,
    );
    seed_attached_merge_request(&mounted, &event).await?;
    let before = attached_update_snapshot(&mounted.pool, &mounted.project).await?;
    assert_eq!(before["card"]["revision"], json!(1));
    assert_eq!(before["source"]["revision"], json!(1));
    assert_eq!(before["source"]["state"], json!("open"));
    assert_eq!(before["card"]["metadata"]["pullRequestHeadSha"], "1234567890123456789012345678901234567890");
    assert_eq!(before["card"]["metadata"]["pullRequestHeadAt"], ATTACHED_ORIGINAL_HEAD_AT);
    assert_eq!(before["ingress"], json!(0));

    let response = request(
        &mounted.router,
        Method::POST,
        "/web/gitlab/webhook",
        body.clone(),
        &[
            ("x-gitlab-event", "Merge Request Hook"),
            ("x-gitlab-token", WEBHOOK_SECRET),
            ("webhook-id", &delivery),
        ],
    )
    .await?;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(response).await?, json!({"ok":true}));
    let after = attached_update_snapshot(&mounted.pool, &mounted.project).await?;
    assert_eq!(after["card"]["metadata"]["pullRequestHeadSha"], expected["headSha"]);
    assert_eq!(after["card"]["metadata"]["pullRequestHeadAt"], expected["headAt"]);
    assert_eq!(after["card"]["metadata"]["pullRequestHeadDeliveryId"], Value::Null);
    assert_eq!(after["card"]["metadata"]["reviewVerdict"], "approved");
    assert_eq!(after["card"]["revision"], expected["cardRevision"]);
    assert_eq!(after["receiptItem"], expected["receiptItemId"]);
    assert_eq!(after["receiptRevision"], expected["receiptRevision"]);
    assert_eq!(after["source"]["revision"], expected["sourceRevision"]);
    assert_eq!(after["source"]["state"], "open");
    assert_eq!(after["source"]["metadata"]["headBranch"], "fixture-attached-branch");
    assert_eq!(after["source"]["metadata"]["preserve"], true);
    assert_eq!(after["ingress"], json!(1));
    assert_eq!(after["evaluations"], json!(1));
    assert_eq!(after["decisions"], json!(0));
    assert_eq!(after["receipt"]["status"], expected["receiptStatus"]);
    assert_eq!(after["receipt"]["decisions"], expected["receiptDecisions"]);
    assert_eq!(after["identities"], json!([expected["receiptIdentity"]]));
    assert_eq!(after["identities"], json!([identity]));
    assert_ne!(after["boardVersion"], before["boardVersion"]);

    let duplicate = request(
        &mounted.router,
        Method::POST,
        "/web/gitlab/webhook",
        body,
        &[
            ("x-gitlab-event", "Merge Request Hook"),
            ("x-gitlab-token", WEBHOOK_SECRET),
            ("webhook-id", &delivery),
        ],
    )
    .await?;
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(duplicate).await?, json!({"ok":true}));
    assert_eq!(attached_update_snapshot(&mounted.pool, &mounted.project).await?, after);
    assert_eq!(mounted._requester.request_count.load(Ordering::SeqCst), 0);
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
        .method(method)
        .uri(path)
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

fn webhook_request_body(requester: &LocalRequester) -> TestResult<String> {
    let mut cases: Value = serde_json::from_str(include_str!(
        "../factory-gitlab/tests/fixtures/untrusted_arrivals.json"
    ))?;
    let payload = cases
        .as_array_mut()
        .and_then(|cases| cases.first_mut())
        .and_then(|case| case.get_mut("payload"))
        .ok_or("GitLab arrival requester fixture is missing its payload")?;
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
    Ok(json!({"ingress":ingress,"identities":identities,"evaluations":evaluations,"decisions":decisions,"deferred":deferred,"items":items,"cards":cards,"sources":sources}))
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
    let card_id: String = sqlx::query_scalar(
        "SELECT id::text FROM factory_board_items WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(&mounted.project)
    .fetch_one(&mounted.pool)
    .await?;
    let initial_entry = format!("decision:gitlab:99:{DELIVERY_ID}:issue-intake:{card_id}:initial-entry");
    let committed = intake_snapshot(&mounted.pool, &mounted.project).await?;
    assert_eq!(
        committed,
        json!({"ingress":2,"identities":[initial_entry,"gitlab:99:native-intake-retry-delivery-1"],"evaluations":2,"decisions":1,"deferred":1,"items":1,"cards":1,"sources":1}),
        "retrying must commit the webhook and initial-entry evaluations for exactly one linked card"
    );
    let duplicate = send_delivery(&mounted.router, &body).await?;
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(duplicate).await?, json!({"ok":true}));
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
