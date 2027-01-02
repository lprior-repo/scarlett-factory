use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::api_runs::{self, Identity, Start};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::units::contract::principal::CredentialKind;
use crate::units::contract::{CredentialStore, NewCredential, ProjectScope};
use super::sessions::{PgSessionStore, Scope, SessionStore, Ulid};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    app: Router,
    pool: PgPool,
    project: Uuid,
    foreign: Uuid,
    key: crate::units::SandboxEnvKey,
    _db: ReplayDb,
}

impl Fixture {
    async fn new() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let url = db.url();
        let pool = PgPool::connect(&url).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        crate::fresh_schema::reconcile_scarlett_tables(&pool).await?;
        crate::units::custom_provider_readiness::ensure_schema(&pool).await?;
        crate::units::model_credential_readiness::ensure_schema(&pool).await?;
        let project = Uuid::new_v4();
        let foreign = Uuid::new_v4();
        for id in [project, foreign] {
            sqlx::query("INSERT INTO projects (id,org_id,created_by,name,description,created_at,updated_at) VALUES ($1,'acme','fixture','Test project','Stored project description',now(),now())")
                .bind(id).execute(&pool).await?;
        }
        credential(&pool, "primary-fixture", "fixture", project).await?;
        credential(&pool, "secondary-fixture", "other", project).await?;
        credential(&pool, "foreign-fixture", "visitor", foreign).await?;
        let mut storage = crate::units::agent_controller::test_support::storage_at(&url);
        storage.pool = pool.clone();
        let key = storage.sandbox_env_key.clone();
        let runtime = crate::units::DispatchRuntime::with_fleet_config(pool.clone(), tokio::sync::watch::channel(false).1, None, None);
        let app = crate::units::router(storage, Arc::default(), Arc::new(tokio::sync::Notify::new()), crate::units::Original::Disabled, runtime);
        Ok(Self { app, pool, project, foreign, key, _db: db })
    }

    async fn start(&self, project: Uuid) -> TestResult<api_runs::Run> {
        let scope = api_runs::Scope::new("acme", project.to_string())?;
        Ok(api_runs::start(&self.pool, &scope, Start {
            identity: Identity::Key(Uuid::new_v4().to_string()),
            source: "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n".to_owned(),
            context: json!({}),
            title: "Saved run".to_owned(),
            parent: None,
            labels: json!({}),
            settings: json!({}),
            alias: None,
        }).await?)
    }

    fn scope(&self, project: Uuid) -> Scope {
        Scope::new("acme", project.to_string())
    }

    async fn send(&self, method: Method, path: &str, project: Option<Uuid>, token: &str, body: Option<Value>) -> TestResult<Response> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method).uri(path)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, "http://localhost:4111")
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        if let Some(project) = project {
            builder = builder.header(ProjectScope::HEADER, project.to_string());
        }
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        Ok(self.app.clone().oneshot(builder.body(body)?).await?)
    }

    async fn get(&self, path: &str) -> TestResult<Value> {
        payload(self.send(Method::GET, path, Some(self.project), "primary-fixture", None).await?, StatusCode::OK).await
    }

    async fn foreign_get(&self, path: &str) -> TestResult<()> {
        assert_eq!(self.send(Method::GET, path, Some(self.foreign), "foreign-fixture", None).await?.status(), StatusCode::NOT_FOUND, "{path}");
        Ok(())
    }
}

async fn credential(pool: &PgPool, token: &str, user: &str, project: Uuid) -> TestResult {
    let now = jiff::Timestamp::now();
    CredentialStore::new(pool.clone()).insert(NewCredential {
        id: Uuid::new_v4(), token, kind: CredentialKind::Token, org_id: "acme", user_id: user,
        project_ids: &[project], default_project_id: None, run_id: None,
        sandbox_inventory: false, run_tools: false,
        expires_at: now.checked_add(jiff::SignedDuration::from_hours(1))?, created_at: now,
    }).await?;
    Ok(())
}

async fn payload(response: Response, status: StatusCode) -> TestResult<Value> {
    let actual = response.status();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024).await?;
    assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

async fn frame(body: &mut Body) -> TestResult<String> {
    let frame = tokio::time::timeout(Duration::from_secs(5), body.frame()).await?
        .ok_or("closed stream")??;
    Ok(String::from_utf8(frame.into_data().map_err(|_| "expected SSE bytes")?.to_vec())?)
}

async fn append(store: &PgSessionStore, scope: &Scope, run: &Ulid, session: &Ulid, name: &str, properties: Value, millis: i64) -> TestResult {
    store.append(scope, run, session, name, properties, jiff::Timestamp::from_millisecond(millis)?).await?;
    Ok(())
}

#[tokio::test]
async fn stored_session_history_preserves_projection_order_and_project_scope() -> TestResult {
    let fixture = Fixture::new().await?;
    let run: Ulid = api_runs::uuid_to_ulid(fixture.start(fixture.project).await?.id).to_string().parse()?;
    let scope = fixture.scope(fixture.project);
    let store = PgSessionStore::new(fixture.pool.clone());
    let older = Ulid::new();
    let newer = Ulid::new();
    append(&store, &scope, &run, &older, "run.session.created", json!({"title":"older"}), 1000).await?;
    append(&store, &scope, &run, &newer, "run.session.created", json!({"title":"newer"}), 2000).await?;
    let turn = Ulid::new();
    append(&store, &scope, &run, &older, "run.session.turn.started", json!({"turn_id":turn,"input":"hello"}), 3000).await?;
    sqlx::query("INSERT INTO scarlett_api_sessions (org_id,project_id,session_id,seq,run_id,event_name,recorded_at_ms,properties_json) SELECT 'acme',$1,$2,n,$3,'run.session.agent.message',3000+n,jsonb_build_object('sequence',n) FROM generate_series(3, 1201) n")
        .bind(fixture.project.to_string()).bind(older.as_str()).bind(run.as_str()).execute(&fixture.pool).await?;
    let detail_path = format!("/api/v1/sessions/{older}");
    let detail = fixture.get(&detail_path).await?;
    assert_eq!(detail["last_seq"], 1201);
    assert_eq!(detail["title"], "older");
    assert_eq!(detail["active_turn"]["id"], turn.as_str());
    assert_eq!(detail["active_turn"]["input"], "hello");
    assert_eq!(detail["updated_at"], "1970-01-01T00:00:04.201Z");
    let list = format!("/api/v1/runs/{run}/sessions?page[limit]=1");
    let first = fixture.get(&list).await?;
    assert_eq!(first["data"][0]["id"], older.as_str());
    assert_eq!(first["meta"]["has_more"], true);
    let next = fixture.get(&format!("{list}&page[offset]=1")).await?;
    assert_eq!(next["data"][0]["id"], newer.as_str());
    assert_eq!(next["meta"]["has_more"], false);
    let by_creation = fixture.get(&format!("{list}&order=created_desc")).await?;
    assert_eq!(by_creation["data"][0]["id"], newer.as_str());
    let events = format!("{detail_path}/events?since_seq=1200&limit=1");
    let page = fixture.get(&events).await?;
    assert_eq!(page["data"][0]["properties"]["sequence"], 1200);
    assert_eq!(page["meta"]["has_more"], true);
    for path in [&detail_path, &list, &events] {
        fixture.foreign_get(path).await?;
    }
    append(&store, &scope, &run, &older, "run.session.turn.failed", json!({"turn_id":turn}), 5000).await?;
    let detail = fixture.get(&detail_path).await?;
    assert_eq!(detail["status"], "failed");
    assert_eq!(detail["last_seq"], 1202);
    assert!(detail["active_turn"].is_null());
    Ok(())
}

#[tokio::test]
async fn stored_session_attach_pages_replay_and_tails_other_project_members() -> TestResult {
    let fixture = Fixture::new().await?;
    let run: Ulid = api_runs::uuid_to_ulid(fixture.start(fixture.project).await?.id).to_string().parse()?;
    let session = Ulid::new();
    sqlx::query("INSERT INTO scarlett_api_sessions (org_id,project_id,session_id,seq,run_id,event_name,recorded_at_ms,properties_json) SELECT 'acme',$1,$2,n,$3,CASE WHEN n = 1 THEN 'run.session.created' ELSE 'run.session.agent.message' END,n,jsonb_build_object('sequence',n) FROM generate_series(1, 258) n")
        .bind(fixture.project.to_string()).bind(session.as_str()).bind(run.as_str()).execute(&fixture.pool).await?;
    let path = format!("/api/v1/sessions/{session}/attach?since_seq=1");
    fixture.foreign_get(&path).await?;
    let response = fixture.send(Method::GET, &path, Some(fixture.project), "secondary-fixture", None).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut buffer = Vec::new();
    for seq in 1..=258 {
        let frame = super::tests::next_sse(&mut body, &mut buffer).await;
        assert!(frame.contains(&format!("\"sequence\":{seq}}}")), "{frame}");
    }
    let scope = fixture.scope(fixture.project);
    let store = PgSessionStore::new(fixture.pool.clone());
    append(&store, &scope, &run, &session, "run.session.agent.message", json!({"sequence":259}), 259).await?;
    let frame = super::tests::next_sse(&mut body, &mut buffer).await;
    assert!(frame.contains("\"sequence\":259}"), "{frame}");
    Ok(())
}

async fn append_global_record(pool: &PgPool, run: Uuid, marker: &str) -> TestResult<u64> {
    use scarlett_runtime::flow::store::{codec, stream, types::Record};

    let bytes = codec::encode(&[Record {
        origin: "fixture".to_owned(),
        body: json!({"marker": marker}).to_string(),
    }])?;
    let mut tx = pool.begin().await?;
    let first_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(first_seq + count),0)::bigint FROM flow.record WHERE run_id=$1 AND execution=0",
    ).bind(run).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO flow.record (run_id,execution,first_seq,count,body) VALUES ($1,0,$2,1,$3)")
        .bind(run).bind(first_seq).bind(bytes).execute(&mut *tx).await?;
    let positions = stream::append_flow_records(&mut tx, &[stream::StreamAppend {
        run_id: run, execution: 0, first_seq, record_count: 1,
    }]).await?;
    tx.commit().await?;
    Ok(u64::try_from(positions.first().ok_or("record has no stream position")?.last_stream_seq)?)
}

async fn global_marker(body: &mut Body) -> TestResult<Value> {
    for _ in 0..16 {
        let chunk = frame(body).await?;
        let Some(data) = chunk.lines().find_map(|line| line.strip_prefix("data:")) else {
            continue;
        };
        let value: Value = serde_json::from_str(data.trim())?;
        if value["error"].is_string() || value["item"]["record"]["body"]["marker"].is_string() {
            return Ok(value);
        }
    }
    Err("no stored marker on the global stream".into())
}

#[tokio::test]
async fn global_attach_delivers_only_stored_records_from_granted_projects() -> TestResult {
    let fixture = Fixture::new().await?;
    let allowed = fixture.start(fixture.project).await?.id;
    let forbidden = fixture.start(fixture.foreign).await?.id;
    let allowed_text = api_runs::uuid_to_ulid(allowed).to_string();
    let forbidden_text = api_runs::uuid_to_ulid(forbidden).to_string();
    let response = fixture.send(Method::GET, &format!("/api/v1/attach?run_id={forbidden_text}"), None, "primary-fixture", None).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = fixture.send(Method::GET, "/api/v1/attach", None, "primary-fixture", None).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let foreign = fixture.send(Method::GET, "/api/v1/attach", None, "foreign-fixture", None).await?;
    assert_eq!(foreign.status(), StatusCode::OK);
    let foreign_seq = append_global_record(&fixture.pool, forbidden, "foreign project marker").await?;
    let local_seq = append_global_record(&fixture.pool, allowed, "granted project marker").await?;
    for (response, id, seq, marker) in [
        (response, allowed_text, local_seq, "granted project marker"),
        (foreign, forbidden_text, foreign_seq, "foreign project marker"),
    ] {
        let mut body = response.into_body();
        let event = global_marker(&mut body).await?;
        assert_eq!(event["run_id"], id);
        assert_eq!(event["stream_seq"], seq);
        assert_eq!(event["item"]["record"]["body"]["marker"], marker);
        assert!(tokio::time::timeout(Duration::from_millis(550), body.frame()).await.is_err());
    }
    Ok(())
}

async fn scoped_version(fixture: &Fixture, project: Uuid, description: &str) -> TestResult<scarlett_runtime::api_runs::versions::StoredVersion> {
    use scarlett_runtime::api_runs::versions::{self, ProjectScope, WorkflowVersion};

    let version = versions::create(&fixture.pool, &ProjectScope::new("acme".to_owned(), project), &WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([
            ("workflow.yaml".to_owned(), "version: scarlett/v1\nname: Deployed\ngoal: Check deployed service\nwhen:\n  manual: {}\nsteps:\n  - id: done\n    step: noop\n".to_owned()),
            ("workflow.toml".to_owned(), format!("[workflow]\ndescription = {description:?}\n[workflow.metadata]\ntier = 'production'\n[run.execution]\nparallelism = 3\n")),
        ]),
        workflow_dependencies: BTreeMap::new(),
    }).await?;
    Ok(version)
}

async fn freeze_workflow(fixture: &Fixture, project: Uuid, version: &scarlett_runtime::api_runs::versions::StoredVersion) -> TestResult<Uuid> {
    use scarlett_runtime::api_runs::{definitions, versions::ProjectScope};

    let scope = ProjectScope::new("acme".to_owned(), project);
    let run_id = definitions::Ulid(ulid::Ulid::new());
    definitions::freeze(&fixture.pool, &scope, run_id, &definitions::RunIntent {
        workflow_version_id: version.id,
        target: definitions::RunTarget::None {},
        args: Default::default(),
        environment_id: Some("default".to_owned()),
        manifest_settings: None,
        parent_id: None,
        title: None,
        goal: None,
    }, version, "Scheduled deployment".to_owned(),
    definitions::Principal::user("fixture".to_owned(), "fixture".to_owned(), "fixture".to_owned(), definitions::AuthMethod::Github)).await?;
    Ok(api_runs::ulid_to_uuid(ulid::Ulid::from_string(&run_id.to_string())?))
}

#[tokio::test]
async fn workflow_list_reads_latest_native_run_and_next_scoped_schedule() -> TestResult {
    let fixture = Fixture::new().await?;
    let local = scoped_version(&fixture, fixture.project, "Local deployment").await?;
    let foreign = scoped_version(&fixture, fixture.foreign, "Foreign deployment").await?;
    let old = freeze_workflow(&fixture, fixture.project, &local).await?;
    let recent = freeze_workflow(&fixture, fixture.project, &local).await?;
    let private = freeze_workflow(&fixture, fixture.foreign, &foreign).await?;
    for (run, project, date, baseline) in [
        (old, fixture.project, "2020-01-01", 1),
        (recent, fixture.project, "2021-04-05", 2),
        (private, fixture.foreign, "2022-06-07", 3),
    ] {
        sqlx::query("UPDATE public.scarlett_api_runs SET created_at=$2::text::timestamptz WHERE run_id=$1")
            .bind(run).bind(format!("{date}T00:00:00Z")).execute(&fixture.pool).await?;

        sqlx::query("INSERT INTO public.scarlett_schedules (id,org_id,project_id,owner_user_id,target,cron,status,next_fire_at,created_at,updated_at) VALUES ($1,'acme',$2,'fixture',$3,$4,'active',$5,0,0)")
            .bind(Uuid::new_v4().to_string()).bind(project).bind(json!({"type":"workflow","workflowId":"deployed"}))
            .bind(format!("{baseline} 5 * * *")).bind(1_700_000_000_000i64 - i64::from(baseline)*1000).execute(&fixture.pool).await?;
    }
    let list = fixture.get("/api/v1/workflows?page[limit]=1").await?;
    assert_eq!(list["data"][0]["workflow_version_id"], local.id.to_string());
    assert_eq!(list["data"][0]["last_run"]["ran_at"], "2021-04-05T00:00:00Z");
    assert_eq!(list["data"][0]["schedule"], json!({"expression":"2 5 * * *","next_run":"2023-11-14T22:13:18Z"}));
    assert_eq!(list["pagination"]["has_more"], false);
    let other = payload(fixture.send(Method::GET, "/api/v1/workflows", Some(fixture.foreign), "foreign-fixture", None).await?, StatusCode::OK).await?;
    assert_eq!(other["data"][0]["workflow_version_id"], foreign.id.to_string());
    assert_eq!(other["data"][0]["last_run"]["ran_at"], "2022-06-07T00:00:00Z");
    assert_eq!(other["data"][0]["schedule"]["expression"], "3 5 * * *");
    Ok(())
}

#[tokio::test]
async fn workflow_detail_reads_its_frozen_configuration_and_scoped_environment() -> TestResult {
    let fixture = Fixture::new().await?;
    let local = scoped_version(&fixture, fixture.project, "Local deployment").await?;
    let foreign = scoped_version(&fixture, fixture.foreign, "Foreign deployment").await?;
    for (project, directory) in [(fixture.project, "/local"), (fixture.foreign, "/foreign")] {
        sqlx::query("INSERT INTO scarlett_api_environments (org_id,project_id,id,revision,provider,cwd,network_mode,network_allow_json,lifecycle_preserve,lifecycle_stop_on_terminal,labels_json,env_json) VALUES ('acme',$1,'deployer','fixture','docker',$2,'none','[]',false,true,'{}','{}')")
            .bind(project.to_string()).bind(directory).execute(&fixture.pool).await?;
    }
    let path = "/api/v1/workflows/deployed";
    let detail = fixture.get(path).await?;
    assert_eq!(detail["workflow_version_id"], local.id.to_string());
    assert_eq!(detail["description"], "Local deployment");
    assert_eq!(detail["settings"]["workflow"]["metadata"]["tier"], "production");
    assert_eq!(detail["settings"]["run"]["execution"]["parallelism"], 3);
    assert_eq!(detail["settings"]["run"]["goal"], "Check deployed service");
    assert_eq!(detail["settings"]["project"]["description"], "Stored project description");
    assert_eq!(detail["settings"]["environments"]["deployer"]["cwd"], "/local");
    let other = payload(fixture.send(Method::GET, path, Some(fixture.foreign), "foreign-fixture", None).await?, StatusCode::OK).await?;
    assert_eq!(other["workflow_version_id"], foreign.id.to_string());
    assert_eq!(other["description"], "Foreign deployment");
    assert_eq!(other["settings"]["environments"]["deployer"]["cwd"], "/foreign");
    Ok(())
}

const PROVIDER: &str = "session-transport-fixture";
const MODEL: &str = "fixture-chat";
const PROVIDER_TOKEN: &str = "synthetic-session-provider-token";
const SUCCESS_INPUT: &str = "Return the successful fixture response.";
const CANCEL_INPUT: &str = "Hold the fixture response open.";
const PROVIDER_OUTPUT: &str = "Response from the stored model endpoint.";

async fn provider_response(
    headers: axum::http::HeaderMap,
    axum::Json(request): axum::Json<Value>,
    received: tokio::sync::mpsc::Sender<String>,
) -> Response {
    use axum::response::IntoResponse as _;

    let input = request["messages"].as_array().and_then(|messages| {
        messages.iter().rev().find(|item| item["role"] == "user")
    }).and_then(|message| message["content"].as_str());
    if headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok())
        != Some(concat!("Bearer ", "synthetic-session-provider-token"))
        || request["model"] != MODEL || request["stream"] != true
        || !matches!(input, Some(SUCCESS_INPUT | CANCEL_INPUT))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(input) = input else { return StatusCode::BAD_REQUEST.into_response() };
    if received.try_send(input.to_owned()).is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let response = if input == CANCEL_INPUT {
        let stream = futures_util::stream::pending::<Result<bytes::Bytes, std::io::Error>>();
        Body::from_stream(stream)
    } else {
        let chunk = json!({"id":"session-fixture","object":"chat.completion.chunk","model":MODEL,"choices":[{"index":0,"delta":{"content":PROVIDER_OUTPUT},"finish_reason":"stop"}]});
        let usage = json!({"id":"session-fixture","object":"chat.completion.chunk","model":MODEL,"choices":[],"usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5}});
        Body::from(format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n"))
    };
    ([(header::CONTENT_TYPE, "text/event-stream")], response).into_response()
}

async fn install_provider(
    fixture: &Fixture,
) -> TestResult<(tokio::task::JoinSet<std::io::Result<()>>, tokio::sync::mpsc::Receiver<String>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let (received, requests) = tokio::sync::mpsc::channel(4);
    let app = Router::new().route("/v1/chat/completions", axum::routing::post(move |headers, body| {
        provider_response(headers, body, received.clone())
    }));
    let mut server = tokio::task::JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await });
    let token = fixture.key.encrypt(PROVIDER_TOKEN)?;
    sqlx::query("INSERT INTO custom_providers (id,org_id,created_by,provider_id,name,url,api_key,auth_scheme,models,created_at,updated_at) VALUES ($1,'acme','fixture',$2,$2,$3,$4,'bearer',$5,now(),now())")
        .bind(Uuid::new_v4()).bind(PROVIDER).bind(endpoint).bind(token).bind(json!([MODEL]))
        .execute(&fixture.pool).await?;
    sqlx::query("UPDATE projects SET model_scope='factory' WHERE org_id='acme' AND id=$1")
        .bind(fixture.project).execute(&fixture.pool).await?;
    Ok((server, requests))
}

async fn create_stored_session(fixture: &Fixture) -> TestResult<(String, String)> {
    let run = fixture.start(fixture.project).await?.ulid().to_string();
    let path = format!("/api/v1/runs/{run}/sessions");
    let input = json!({"title":"Stored model session","provider":PROVIDER,"model":MODEL});
    for grant in [fixture.project, fixture.foreign] {
        let denied = fixture.send(Method::POST, &path, Some(grant), "foreign-fixture", Some(input.clone())).await?;
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    }
    let created = payload(fixture.send(Method::POST, &path, Some(fixture.project), "primary-fixture", Some(input)).await?, StatusCode::CREATED).await?;
    let session = created["id"].as_str().ok_or("session ID missing")?.to_owned();
    assert_eq!(created["run_id"], run);
    assert_eq!(created["model"], MODEL);
    assert_eq!(created["provider"], PROVIDER);
    let rows = fixture.get(&path).await?;
    assert_eq!(rows["data"], json!([created]));
    Ok((run, session))
}

async fn turn_stream(response: Response) -> TestResult<Vec<Value>> {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = tokio::time::timeout(Duration::from_secs(15), to_bytes(response.into_body(), 1024 * 1024)).await??;
    let stream = std::str::from_utf8(&bytes)?;
    stream.lines().filter_map(|line| line.strip_prefix("data:")).map(|value| {
        serde_json::from_str(value.trim()).map_err(Into::into)
    }).collect()
}

async fn assert_persisted_turn(fixture: &Fixture, session: &str, events: &[Value], name: &str) -> TestResult {
    let detail = fixture.get(&format!("/api/v1/sessions/{session}")).await?;
    assert_eq!(detail["status"], "idle", "{detail}");
    assert!(detail["active_turn"].is_null(), "{detail}");
    let stored = fixture.get(&format!("/api/v1/sessions/{session}/events?since_seq=2")).await?;
    assert_eq!(stored["data"], json!(events));
    let terminal = events.last().ok_or("turn stream had no stored terminal event")?;
    assert_eq!(terminal["event"], name, "{events:?}");
    assert_eq!(detail["last_seq"], terminal["seq"]);
    Ok(())
}

#[tokio::test]
async fn production_session_create_and_submit_use_the_stored_run_model_and_events() -> TestResult {
    let fixture = Fixture::new().await?;
    let (_provider, mut requests) = install_provider(&fixture).await?;
    let (_, session) = create_stored_session(&fixture).await?;
    let path = format!("/api/v1/sessions/{session}/turns");
    let turn = Ulid::new();
    let input = json!({"turn_id":turn,"input":SUCCESS_INPUT});
    for grant in [fixture.project, fixture.foreign] {
        let denied = fixture.send(Method::POST, &path, Some(grant), "foreign-fixture", Some(input.clone())).await?;
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    }
    let response = fixture.send(Method::POST, &path, Some(fixture.project), "primary-fixture", Some(input)).await?;
    assert_eq!(response.headers().get("x-scarlett-turn-id").and_then(|id| id.to_str().ok()), Some(turn.as_str()));
    let events = turn_stream(response).await?;
    assert_eq!(requests.try_recv()?, SUCCESS_INPUT);
    assert!(requests.try_recv().is_err());
    assert_eq!(events[0]["properties"]["input"], SUCCESS_INPUT);
    assert!(events.iter().any(|event| event["event"] == "run.session.assistant_message" && event["properties"]["text"] == PROVIDER_OUTPUT), "{events:?}");
    assert_eq!(events.last().ok_or("turn stream was empty")?["properties"]["output"], PROVIDER_OUTPUT);
    assert_persisted_turn(&fixture, &session, &events, "run.session.turn.succeeded").await
}

#[tokio::test]
async fn production_session_interrupt_stops_a_live_turn_without_foreign_project_access() -> TestResult {
    let fixture = Fixture::new().await?;
    let (_provider, mut requests) = install_provider(&fixture).await?;
    let (_, session) = create_stored_session(&fixture).await?;
    let path = format!("/api/v1/sessions/{session}/turns");
    let turn = Ulid::new();
    let interrupt = format!("{path}/{turn}/interrupt");
    let input = json!({"turn_id":turn,"input":CANCEL_INPUT});
    let response = fixture.send(Method::POST, &path, Some(fixture.project), "primary-fixture", Some(input)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let observed = tokio::time::timeout(Duration::from_secs(10), requests.recv()).await?;
    assert_eq!(observed.as_deref(), Some(CANCEL_INPUT));
    for grant in [fixture.project, fixture.foreign] {
        assert_eq!(fixture.send(Method::POST, &interrupt, Some(grant), "foreign-fixture", None).await?.status(), StatusCode::NOT_FOUND);
    }
    let active = fixture.get(&format!("/api/v1/sessions/{session}")).await?;
    assert_eq!(active["active_turn"]["id"], turn.as_str(), "{active}");
    let conflict = fixture.send(Method::POST, &path, Some(fixture.project), "primary-fixture", Some(json!({"input":"An overlapping turn."}))).await?;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(conflict.headers().get("x-scarlett-active-turn-id").and_then(|id| id.to_str().ok()), Some(turn.as_str()));
    let requested = payload(fixture.send(Method::POST, &interrupt, Some(fixture.project), "primary-fixture", None).await?, StatusCode::ACCEPTED).await?;
    assert_eq!(requested["event"], "run.session.turn.interrupt_requested");
    let events = turn_stream(response).await?;
    assert!(events.contains(&requested), "{events:?}");
    assert!(!events.iter().any(|event| event["event"] == "run.session.assistant_message"));
    assert_persisted_turn(&fixture, &session, &events, "run.session.turn.interrupted").await?;
    assert_eq!(fixture.send(Method::POST, &interrupt, Some(fixture.project), "primary-fixture", None).await?.status(), StatusCode::CONFLICT);
    Ok(())
}
