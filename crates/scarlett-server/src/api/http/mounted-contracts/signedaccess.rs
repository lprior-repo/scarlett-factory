use super::*;
use crate::units::auth::BrowserLoginPolicy;
use crate::units::contract::{CredentialKind, CredentialStore, NewCredential, ProjectScope};
use jiff::Timestamp;
use sqlx::PgPool;
use ulid::Ulid;
use uuid::Uuid;

const ORG: &str = "access-owner";
const OTHER_ORG: &str = "access-outsider";
const USER: &str = "access-user";
const PROJECT: &str = "a3010000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "a3010000-0000-4000-8000-000000000002";
const LOCAL_PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const RUN: &str = "a3010000-0000-4000-8000-000000000003";
const PEER_RUN: &str = "a3010000-0000-4000-8000-000000000004";
const CARD: &str = "a3010000-0000-4000-8000-000000000005";
const DECISION: &str = "a3010000-0000-4000-8000-000000000006";
const INSTALLATION: &str = "a3010000-0000-4000-8000-000000000007";
const REPOSITORY: &str = "a3010000-0000-4000-8000-000000000008";
const CONNECTION: &str = "a3010000-0000-4000-8000-000000000009";
const LINK: &str = "a3010000-0000-4000-8000-000000000010";
const LOCAL_REPOSITORY: &str = "a3010000-0000-4000-8000-000000000011";
const OTHER_INSTALLATION: &str = "a3010000-0000-4000-8000-000000000012";
const OTHER_REPOSITORY: &str = "a3010000-0000-4000-8000-000000000013";
const OTHER_CONNECTION: &str = "a3010000-0000-4000-8000-000000000014";
const OTHER_LINK: &str = "a3010000-0000-4000-8000-000000000015";
const THREAD: &str = "access-thread";
const EXPERIMENT: &str = "access-experiment";
const SOURCE: &str = "fixture/access-source";
const OWNER: &str = "mounted-access-owner-session";
const OUTSIDER: &str = "mounted-access-outsider-session";
const WORKER: &str = "mounted-access-worker-token";
const LOCAL_SESSION: &str = "mounted-access-local-session";
const SAME_ORIGIN: &str = "http://localhost";

#[derive(Clone, Copy)]
enum CredentialHeader {
    Session,
    Bearer,
}

#[derive(Clone, Copy)]
struct Caller {
    credential: Option<(CredentialHeader, &'static str)>,
    project: Option<&'static str>,
    origin: &'static str,
}

impl Caller {
    fn session(token: &'static str, project: &'static str) -> Self {
        Self { credential: Some((CredentialHeader::Session, token)), project: Some(project), origin: SAME_ORIGIN }
    }

    fn worker() -> Self {
        Self { credential: Some((CredentialHeader::Bearer, WORKER)), project: Some(PROJECT), origin: SAME_ORIGIN }
    }

    fn anonymous() -> Self {
        Self { credential: None, project: None, origin: SAME_ORIGIN }
    }
}

async fn call(router: &Router, caller: Caller, method: Method, path: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method).uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, caller.origin)
        .header(header::ACCEPT, "application/json")
        .header("sec-fetch-site", "same-origin");
    if let Some(project) = caller.project {
        request = request.header(ProjectScope::HEADER, project);
    }
    if let Some((kind, token)) = caller.credential {
        let (name, value) = match kind {
            CredentialHeader::Session => (header::COOKIE, format!("scarlett_session={token}")),
            CredentialHeader::Bearer => (header::AUTHORIZATION, format!("Bearer {token}")),
        };
        request = request.header(name, value);
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&body)?)
    };
    let response = timeout(Duration::from_secs(15), router.clone().oneshot(request.body(body)?)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 128 * 1024).await?;
    let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes)? };
    Ok((status, body))
}

fn router(fx: &Fixture, sign_in: bool) -> Router {
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.integrations = &["github"];
    storage.native_features = true;
    storage.session_repository_registered = true;
    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    crate::units::router(
        storage, Default::default(), Default::default(), crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown_rx),
    )
    .layer(axum::Extension(shutdown))
    .layer(axum::Extension(BrowserLoginPolicy { enabled: sign_in, signup: false }))
}

async fn credential(pool: &PgPool, token: &str, org: &str, user: &str, project: &str, run: Option<Uuid>) -> TestResult {
    let project = Uuid::parse_str(project)?;
    let now = Timestamp::now();
    CredentialStore::new(pool.clone()).insert(NewCredential {
        id: Uuid::new_v4(), token,
        kind: if run.is_some() { CredentialKind::Worker } else { CredentialKind::Session },
        org_id: org, user_id: user, project_ids: &[project], default_project_id: Some(project),
        run_id: run, sandbox_inventory: false, run_tools: false,
        expires_at: now + jiff::Span::new().hours(1), created_at: now,
    }).await?;
    Ok(())
}

async fn seed_projects(fx: &Fixture) -> TestResult {
    for (id, org, token) in [(PROJECT, ORG, OWNER), (OTHER_PROJECT, OTHER_ORG, OUTSIDER)] {
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid,$2,$3,'Access fixture',now(),now())")
            .bind(id).bind(org).bind(USER).execute(&fx.pool).await?;
        credential(&fx.pool, token, org, USER, id, None).await?;
    }
    Ok(())
}

fn run_path(id: &str) -> TestResult<String> {
    let id = Ulid(Uuid::parse_str(id)?.as_u128());
    Ok(format!("/api/v1/runs/{id}"))
}

async fn seed_runs(pool: &PgPool, ids: &[&str]) -> TestResult {
    let graph = scarlett_flow::graph::Graph {
        nodes: vec![scarlett_flow::graph::Node::new("verify")],
        entries: vec![scarlett_flow::graph::NodeId::new(0)],
        ..scarlett_flow::graph::Graph::default()
    };
    let graph = scarlett_flow::check(graph).map_err(|issues| format!("{issues:?}"))?;
    let graph_body = serde_json::to_vec(graph.graph())?;
    let digest = <sha2::Sha256 as sha2::Digest>::digest(&graph_body);
    sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, '', $2)")
        .bind(digest.as_slice()).bind(graph_body).execute(pool).await?;
    sqlx::query("INSERT INTO flow.shard (shard, slot, engine_version) VALUES (0,0,1) ON CONFLICT DO NOTHING")
        .execute(pool).await?;
    for id in ids {
        sqlx::query("INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
                     VALUES ($1::uuid,0,$2,$4,$3,1)")
            .bind(id).bind(PROJECT).bind(digest.as_slice()).bind(id).execute(pool).await?;
        sqlx::query("INSERT INTO scarlett_api_runs (org,project_id,run_id,request_digest,title)
                     VALUES ($1,$2,$3::uuid,$4,'Access run')")
            .bind(ORG).bind(PROJECT).bind(id).bind(digest.as_slice()).execute(pool).await?;
    }
    Ok(())
}

async fn seed_card(pool: &PgPool) -> TestResult {
    sqlx::query("INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
                 VALUES ($1::uuid,$2,$3,'Original card',now(),now())")
        .bind(CARD).bind(ORG).bind(PROJECT).execute(pool).await?;
    sqlx::query("INSERT INTO factory_board_items
                 (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,
                  metadata,revision,created_by,created_at,updated_at,changed_at)
                 VALUES ($1::uuid,$2,$3,$5,'work','[\"planning\"]','[]','{}','{}',1,$4,now(),now(),now())")
        .bind(CARD).bind(ORG).bind(PROJECT).bind(USER).bind(CARD).execute(pool).await?;
    Ok(())
}

async fn seed_decision(pool: &PgPool) -> TestResult {
    crate::units::intake_registry::seed_new_project(pool, ORG, PROJECT).await?;
    sqlx::query("INSERT INTO factory_deferred_decisions
                 (id,org_id,factory_project_id,evaluation_id,idempotency_key,causal_chain,
                  decision,status,attempts,failure_occurrence,available_at,created_at,updated_at)
                 VALUES ($1::uuid,$2,$3,'access-evaluation','access-approval','[]',
                         '{\"type\":\"transition\",\"board\":\"work\",\"stage\":\"execute\"}',
                         'proposed',0,0,now(),now(),now())")
        .bind(DECISION).bind(ORG).bind(PROJECT).execute(pool).await?;
    Ok(())
}

async fn seed_thread(pool: &PgPool) -> TestResult {
    sqlx::query(r#"INSERT INTO scarlett_threads
                   (id,"resourceId",title,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
                   VALUES ($1,$2,'Original thread',now(),now(),now(),now(),$3,$4::uuid)"#)
        .bind(THREAD).bind(USER).bind(ORG).bind(PROJECT).execute(pool).await?;
    Ok(())
}

async fn seed_experiment(pool: &PgPool) -> TestResult {
    crate::units::datasets::ensure_schema(pool).await.map_err(|error| error.to_string())?;
    sqlx::query(r#"INSERT INTO scarlett_datasets (id,name,version,"organizationId","projectId","createdAt","updatedAt")
                   VALUES ('access-dataset','Access dataset',0,$1,$2,now(),now())"#)
        .bind(ORG).bind(PROJECT).execute(pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_experiments
                   (id,name,status,"totalItems","succeededCount","failedCount","skippedCount","datasetId","datasetVersion",
                    "organizationId","projectId","createdAt","updatedAt")
                   VALUES ($1,'Access experiment','completed',1,1,0,0,'access-dataset',0,$2,$3,now(),now())"#)
        .bind(EXPERIMENT).bind(ORG).bind(PROJECT).execute(pool).await?;
    Ok(())
}

async fn seed_repository(pool: &PgPool, org: &str, installation: &str, repository: &str) -> TestResult {
    sqlx::query("INSERT INTO source_control_installations
                 (id,integration_id,org_id,connected_by_user_id,external_id,account_name,account_type,provider_metadata,created_at)
                 VALUES ($1::uuid,'github',$2,$3,$4,'Access fixture','Organization','{}',now())")
        .bind(installation).bind(org).bind(USER).bind(installation).execute(pool).await?;
    sqlx::query("INSERT INTO source_control_repositories
                 (id,installation_id,external_id,slug,default_branch,provider_metadata,created_at,updated_at)
                 VALUES ($1::uuid,$2,$4,$3,'main','{}',now(),now())")
        .bind(repository).bind(installation).bind(SOURCE).bind(repository).execute(pool).await?;
    Ok(())
}

async fn seed_connection(pool: &PgPool, project: &str, installation: &str, repository: &str, connection: &str, link: &str) -> TestResult {
    sqlx::query("INSERT INTO factory_project_source_control_connections
                 (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
                 VALUES ($1::uuid,$2,'github',$3,$4,now())")
        .bind(connection).bind(project).bind(installation).bind(USER).execute(pool).await?;
    sqlx::query("INSERT INTO factory_project_repositories
                 (id,connection_id,repository_id,branch,position,in_environment,created_at,updated_at)
                 VALUES ($1::uuid,$2,$3,'main',1,true,now(),now())")
        .bind(link).bind(connection).bind(repository).execute(pool).await?;
    Ok(())
}

struct Case {
    method: Method,
    path: String,
    denied: Value,
    allowed: Value,
    refusal: &'static str,
    success: StatusCode,
    state: &'static str,
    stored: Value,
}

impl Case {
    async fn check(&self, fx: &Fixture, router: &Router) -> TestResult {
        let outsider = Caller::session(OUTSIDER, OTHER_PROJECT);
        let owner = Caller::session(OWNER, PROJECT);
        let before = self.read_state(&fx.pool).await?;
        let (status, body) = call(router, outsider, self.method.clone(), &self.path, self.denied.clone()).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{}: {body}", self.path);
        let error = if self.path.starts_with("/api/v1/") { &body["errors"][0]["detail"] } else { &body["error"] };
        assert_eq!(error, self.refusal, "{}: {body}", self.path);
        assert_eq!(self.read_state(&fx.pool).await?, before, "{} changed data on refusal", self.path);
        let (status, body) = call(router, owner, self.method.clone(), &self.path, self.allowed.clone()).await?;
        assert_eq!(status, self.success, "{}: {body}", self.path);
        assert_eq!(self.read_state(&fx.pool).await?, self.stored, "{} did not preserve the expected state: {body}", self.path);
        if self.method == Method::GET {
            assert_eq!(body["title"], "Access run");
        }
        Ok(())
    }

    async fn read_state(&self, pool: &PgPool) -> TestResult<Value> {
        Ok(sqlx::query_scalar(self.state).fetch_one(pool).await?)
    }
}

fn approval_path() -> String {
    format!("/web/factory/projects/{PROJECT}/decisions/{DECISION}/approve")
}

const DECISION_STATE: &str = "SELECT jsonb_build_array(status,approved_by) FROM factory_deferred_decisions
                              WHERE id='a3010000-0000-4000-8000-000000000006'";
const CARD_STATE: &str = "SELECT to_jsonb(title) FROM factory_work_items WHERE id='a3010000-0000-4000-8000-000000000005'";
const THREAD_STATE: &str = "SELECT to_jsonb(title) FROM scarlett_threads WHERE id='access-thread'";

fn tenant_cases(run: &str) -> [Case; 8] {
    [
        Case { method: Method::GET, path: run.to_owned(), denied: Value::Null, allowed: Value::Null,
            refusal: "Run not found.", success: StatusCode::OK,
            state: "SELECT to_jsonb(title) FROM scarlett_api_runs WHERE run_id='a3010000-0000-4000-8000-000000000003'",
            stored: json!("Access run") },
        Case { method: Method::PATCH, path: format!("/web/factory/work-items/{CARD}"),
            denied: json!({"title":"Updated card"}), allowed: json!({"title":"Updated card"}),
            refusal: "Work item not found", success: StatusCode::OK, state: CARD_STATE, stored: json!("Updated card") },
        Case { method: Method::POST, path: approval_path(), denied: Value::Null, allowed: Value::Null,
            refusal: "Project not found", success: StatusCode::OK, state: DECISION_STATE, stored: json!(["pending",USER]) },
        Case { method: Method::PUT, path: format!("{run}/pull_request"),
            denied: json!({"html_url":"https://github.com/fixture/access-source/pull/42"}),
            allowed: json!({"html_url":"https://github.com/fixture/access-source/pull/42"}),
            refusal: "Run not found.", success: StatusCode::OK,
            state: "SELECT COALESCE(jsonb_agg(html_url ORDER BY org_id), '[]') FROM scarlett_api_run_pull_requests
                    WHERE run_id='a3010000-0000-4000-8000-000000000003' AND state='link'",
            stored: json!(["https://github.com/fixture/access-source/pull/42"]) },
        Case { method: Method::PATCH, path: format!("/api/memory/threads/{THREAD}?agentId=code-agent"),
            denied: json!({"title":"Updated thread"}), allowed: json!({"title":"Updated thread"}),
            refusal: "Thread not found", success: StatusCode::OK, state: THREAD_STATE, stored: json!("Updated thread") },
        Case { method: Method::DELETE, path: format!("/api/experiments/{EXPERIMENT}"), denied: Value::Null, allowed: Value::Null,
            refusal: "Experiment not found: access-experiment", success: StatusCode::OK,
            state: "SELECT to_jsonb(count(*)) FROM scarlett_experiments WHERE id='access-experiment'", stored: json!(0) },
        Case { method: Method::PUT, path: "/web/intake/bindings".to_owned(),
            denied: json!({"integrationId":"github","sourceId":REPOSITORY,"factoryProjectId":OTHER_PROJECT}),
            allowed: json!({"integrationId":"github","sourceId":REPOSITORY,"factoryProjectId":PROJECT}),
            refusal: "source_not_found", success: StatusCode::OK,
            state: "SELECT COALESCE(jsonb_agg(org_id ORDER BY org_id), '[]') FROM intake_source_subscriptions
                    WHERE source_id='a3010000-0000-4000-8000-000000000008'", stored: json!([ORG]) },
        Case { method: Method::DELETE, path: format!("/web/factory/projects/{PROJECT}/source-control-connections/{CONNECTION}"),
            denied: Value::Null, allowed: Value::Null, refusal: "Source-control connection not found", success: StatusCode::NO_CONTENT,
            state: "SELECT jsonb_build_array(
                       (SELECT count(*) FROM factory_project_source_control_connections WHERE id='a3010000-0000-4000-8000-000000000009'),
                       (SELECT count(*) FROM factory_project_repositories WHERE id='a3010000-0000-4000-8000-000000000010'),
                       (SELECT count(*) FROM factory_project_source_control_connections WHERE id='a3010000-0000-4000-8000-000000000014'),
                       (SELECT count(*) FROM factory_project_repositories WHERE id='a3010000-0000-4000-8000-000000000015'))",
            stored: json!([0,0,1,1]) },
    ]
}

#[tokio::test]
async fn signed_access_hides_other_organizations_resources_without_writing() -> TestResult {
    let fx = fixture().await?;
    seed_projects(&fx).await?;
    seed_runs(&fx.pool, &[RUN]).await?;
    seed_card(&fx.pool).await?;
    seed_decision(&fx.pool).await?;
    seed_thread(&fx.pool).await?;
    seed_experiment(&fx.pool).await?;
    crate::units::intake_init::ensure_schema(&fx.pool).await.map_err(|error| error.to_string())?;
    seed_repository(&fx.pool, ORG, INSTALLATION, REPOSITORY).await?;
    seed_connection(&fx.pool, PROJECT, INSTALLATION, REPOSITORY, CONNECTION, LINK).await?;
    seed_repository(&fx.pool, OTHER_ORG, OTHER_INSTALLATION, OTHER_REPOSITORY).await?;
    seed_connection(&fx.pool, OTHER_PROJECT, OTHER_INSTALLATION, OTHER_REPOSITORY, OTHER_CONNECTION, OTHER_LINK).await?;
    let router = router(&fx, true);
    for case in tenant_cases(&run_path(RUN)?) {
        case.check(&fx, &router).await?;
    }
    Ok(())
}

#[tokio::test]
async fn worker_token_reads_only_its_run_and_cannot_approve_a_proposal() -> TestResult {
    let fx = fixture().await?;
    seed_projects(&fx).await?;
    seed_runs(&fx.pool, &[RUN, PEER_RUN]).await?;
    seed_decision(&fx.pool).await?;
    credential(&fx.pool, WORKER, ORG, USER, PROJECT, Some(Uuid::parse_str(RUN)?)).await?;
    let router = router(&fx, true);
    let owner = Caller::session(OWNER, PROJECT);
    let worker = Caller::worker();
    for (id, expected) in [(RUN, StatusCode::OK), (PEER_RUN, StatusCode::FORBIDDEN)] {
        let path = run_path(id)?;
        let (status, body) = call(&router, worker, Method::GET, &path, Value::Null).await?;
        assert_eq!(status, expected, "{path}: {body}");
        if status == StatusCode::OK {
            assert_eq!(body["title"], "Access run");
        } else {
            assert_eq!(body["errors"][0]["detail"], "Access denied.");
        }
        let (status, body) = call(&router, owner, Method::GET, &path, Value::Null).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body["id"].as_str(), path.rsplit('/').next());
    }
    let path = approval_path();
    let (status, body) = call(&router, worker, Method::POST, &path, Value::Null).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], "Access denied.");
    let decision_state = || sqlx::query_scalar::<_, Value>(DECISION_STATE).fetch_one(&fx.pool);
    assert_eq!(decision_state().await?, json!(["proposed",null]));
    let (status, body) = call(&router, owner, Method::POST, &path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(decision_state().await?, json!(["pending",USER]));
    Ok(())
}

#[tokio::test]
async fn signed_browser_rejects_foreign_origins_before_web_and_api_writes() -> TestResult {
    let fx = fixture().await?;
    seed_projects(&fx).await?;
    seed_card(&fx.pool).await?;
    seed_thread(&fx.pool).await?;
    let router = router(&fx, true);
    let owner = Caller::session(OWNER, PROJECT);
    let foreign = Caller { origin: "https://foreign.example", ..owner };
    for (path, state, original, error) in [
        (format!("/web/factory/work-items/{CARD}"), CARD_STATE, "Original card", "origin_not_allowed"),
        (format!("/api/memory/threads/{THREAD}?agentId=code-agent"), THREAD_STATE, "Original thread", "Origin is not allowed."),
    ] {
        let payload = json!({"title":"Same-origin update"});
        let (status, body) = call(&router, foreign, Method::PATCH, &path, payload.clone()).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"], error, "{path}: {body}");
        let stored = || sqlx::query_scalar::<_, Value>(state).fetch_one(&fx.pool);
        assert_eq!(stored().await?, original, "{path}");
        let (status, body) = call(&router, owner, Method::PATCH, &path, payload).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(stored().await?, "Same-origin update", "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn configured_intake_refuses_anonymous_loopback_and_local_mode_keeps_its_access() -> TestResult {
    let fx = fixture().await?;
    seed_repository(&fx.pool, "local", INSTALLATION, LOCAL_REPOSITORY).await?;
    seed_connection(&fx.pool, LOCAL_PROJECT, INSTALLATION, LOCAL_REPOSITORY, CONNECTION, LINK).await?;
    credential(&fx.pool, LOCAL_SESSION, "local", USER, LOCAL_PROJECT, None).await?;
    let path = "/web/intake/sources?integrationId=github";
    let configured = router(&fx, true);
    for (app, caller, expected) in [
        (&configured, Caller::anonymous(), StatusCode::UNAUTHORIZED),
        (&configured, Caller { project: Some(LOCAL_PROJECT), ..Caller::anonymous() }, StatusCode::UNAUTHORIZED),
        (&configured, Caller::session(LOCAL_SESSION, LOCAL_PROJECT), StatusCode::OK),
        (&router(&fx, false), Caller::anonymous(), StatusCode::OK),
    ] {
        let (status, body) = call(app, caller, Method::GET, path, Value::Null).await?;
        assert_eq!(status, expected, "{body}");
        if expected == StatusCode::OK {
            assert_eq!(body["sources"][0]["id"], LOCAL_REPOSITORY);
            assert_eq!(body["failures"], json!([]));
        } else {
            assert_eq!(body, json!({"error":"unauthorized"}));
        }
    }
    Ok(())
}
