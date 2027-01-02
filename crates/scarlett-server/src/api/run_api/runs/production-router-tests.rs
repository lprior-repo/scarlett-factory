use std::error::Error;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr as _;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::response::Response;
use jiff::{Timestamp, ToSpan as _};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::api_runs::{self, Identity, Run, Scope, Start};
use scarlett_runtime::flow::owner;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgPool};
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::connection_metadata::ConnectionMetadata;
use crate::units::Original;
use crate::units::contract::principal::CredentialKind;
use crate::units::contract::{CredentialStore, NewCredential, ProjectScope};
use crate::units::run_api::runs::RunId;

const SOURCE: &str = "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n";
const ABSENT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

type TestResult = Result<(), Box<dyn Error>>;

struct Fixture {
    app: Router,
    pool: PgPool,
    project: Uuid,
    _db: ReplayDb,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut admin = PgConnection::connect(&db.url()).await?;
        let database = format!("scarlett_run_listing_router_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{database}\""))
            .execute(&mut admin)
            .await?;
        let options = PgConnectOptions::from_str(&db.url())?.database(&database);
        let url = options.to_url_lossy().to_string();
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;
        owner::install(&pool).await?;
        for migration in [
            include_str!("../../../../../../migrations/0100-api-runs.sql"),
            include_str!("../../../../../../migrations/0130-api-blobs.sql"),
            include_str!("../../../../../../migrations/0255-api-run-changes.sql"),
            include_str!("../../../../../../migrations/0552-run-pairing.sql"),
            include_str!("../../../../../../migrations/0370-api-run-control.sql"),
            include_str!("../../../../../../migrations/0456-run-admission.sql"),
            include_str!("../../../../../../migrations/0310-api-credentials.sql"),
            include_str!("../../../../../../migrations/0430-agent-run-tools.sql"),
            include_str!("../../../../../../migrations/0440-agent-run-tools-scope.sql"),
        ] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        sqlx::query(
            "CREATE TABLE projects (\
             id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
             name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
        )
        .execute(&pool)
        .await?;
        let project = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO projects \
             (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1, 'acme', 'user', 'fixture', now(), now())",
        )
        .bind(project)
        .execute(&pool)
        .await?;
        CredentialStore::new(pool.clone())
            .insert(NewCredential {
                id: Uuid::new_v4(),
                token: "valid",
                kind: CredentialKind::Token,
                org_id: "acme",
                user_id: "user",
                project_ids: &[project],
                default_project_id: None,
                run_id: None,
                sandbox_inventory: false,
                run_tools: false,
                expires_at: Timestamp::now().checked_add(1.hours())?,
                created_at: Timestamp::now(),
            })
            .await?;
        let mut storage = crate::units::agent_controller::test_support::storage_at(&url);
        storage.pool = pool.clone();
        let runtime =
            crate::units::DispatchRuntime::new(pool.clone(), tokio::sync::watch::channel(false).1);
        let app = crate::units::router(
            storage,
            Arc::default(),
            Arc::new(tokio::sync::Notify::new()),
            Original::Disabled,
            runtime,
        );
        Ok(Self { app, pool, project, _db: db })
    }

    fn scope(&self) -> Result<Scope, Box<dyn Error>> {
        Ok(Scope::new("acme", self.project.to_string())?)
    }

    async fn start(&self, key: &str, title: &str) -> Result<Run, Box<dyn Error>> {
        Ok(api_runs::start(
            &self.pool,
            &self.scope()?,
            Start {
                identity: Identity::Key(key.to_owned()),
                source: SOURCE.to_owned(),
                context: json!({}),
                title: title.to_owned(),
                parent: None,
                labels: json!({}),
                settings: json!({}),
                alias: None,
            },
        )
        .await?)
    }

    async fn succeed(&self, run: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE flow.run SET status = 'success', finished_at = now() WHERE run_id = $1",
        )
        .bind(run)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(uri)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, "http://localhost:4111")
            .header(header::AUTHORIZATION, "Bearer valid")
            .header(ProjectScope::HEADER, self.project.to_string());
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let mut request = builder.body(body)?;
        let local = IpAddr::from([127, 0, 0, 1]);
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(local, 12345),
            SocketAddr::new(local, 4111),
        ));
        Ok(decode(self.app.clone().oneshot(request).await?).await?)
    }
}

async fn live_pair_stage(fixture: &Fixture) -> Result<(Run, scarlett_runtime::flow::store::types::StepClaim), Box<dyn Error>> {
    use scarlett_runtime::api_runs::control::{Actor, Command, ControlStore, RunId as ControlRunId, Scope as ControlScope};
    use scarlett_runtime::api_runs::pg_control::PgControlStore;
    use scarlett_runtime::flow::{owner::{Owner, StandardPolicy}, store::steps};
    let scope = fixture.scope()?;
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling) VALUES($1,1000) ON CONFLICT DO NOTHING")
        .bind(scope.project()).execute(&fixture.pool).await?;
    let run = api_runs::start(&fixture.pool, &scope, Start {
        identity: Identity::Key("pair-live".into()), source:"finish: writer\nnodes: {writer: {step: model, config: {prompt: 'Write', session: true}}}".into(),
        context:json!({}), title:"Pair".into(), parent:None, labels:json!({}), settings:json!({}), alias:None,
    }).await?;
    let control_scope = ControlScope::new("acme", fixture.project.to_string())?;
    let run_id: ControlRunId = api_runs::uuid_to_ulid(run.id).to_string().parse()?;
    PgControlStore::new(fixture.pool.clone()).apply(&control_scope, &run_id, &Actor::User("user".into()), Command::Start { resume:false }, None).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1").bind(run.id).fetch_one(&fixture.pool).await?;
    let mut owner = Owner::new(fixture.pool.clone(), "pair-owner".into(), "pair-machine".into(), StandardPolicy { model_cost:50, ..StandardPolicy::default() });
    assert!(owner.claim(shard).await?);
    for _ in 0..8 {
        owner.tick().await?;
        if let Some(claim) = steps::claim(&fixture.pool, "model", "pair-machine", "pair-worker", 30_000).await? {
            assert_eq!(claim.key.run_id, run.id);
            return Ok((run, claim));
        }
    }
    Err("model stage did not start".into())
}

#[tokio::test]
async fn pairing_routes_send_once_per_client_message_to_live_stage() -> TestResult {
    use scarlett_runtime::flow::store::steps;

    let fixture = Fixture::new().await?;
    let (run, claim) = live_pair_stage(&fixture).await?;
    let base = format!("/api/v1/runs/{}/pair", id(&run));
    let status = expect(&fixture, Method::GET, &base, None, StatusCode::OK).await?;
    assert_eq!(status["current_pair"], Value::Null);
    assert_eq!(status["targets"], json!([{"stage_id":"writer@1", "node_label":"writer"}]));
    let stage = json!({"stage_id":"writer@1"});
    let pair = expect(&fixture, Method::POST, &base, Some(stage.clone()), StatusCode::OK).await?;
    expect(&fixture, Method::POST, &base, Some(stage), StatusCode::CONFLICT).await?;
    let path = format!("{base}/{}", pair["pair_id"].as_str().ok_or("no pair")?);
    assert_eq!(expect(&fixture, Method::GET, &path, None, StatusCode::OK).await?, pair);
    let messages = format!("{path}/messages");
    let body = json!({"text":"repeat","client_message_id":"one"});
    let first = expect(&fixture, Method::POST, &messages, Some(body.clone()), StatusCode::ACCEPTED).await?;
    let retry = expect(&fixture, Method::POST, &messages, Some(body.clone()), StatusCode::ACCEPTED).await?;
    assert_eq!(first, retry);
    expect(&fixture, Method::POST, &messages, Some(json!({"text":"other","client_message_id":"one"})), StatusCode::CONFLICT).await?;
    expect(&fixture, Method::POST, &messages, Some(json!({"text":"\0"})), StatusCode::BAD_REQUEST).await?;
    let second = expect(&fixture, Method::POST, &messages, Some(json!({"text":"repeat","client_message_id":"two"})), StatusCode::ACCEPTED).await?;
    let pending = steps::pending_steer(&fixture.pool, &claim, 8).await?;
    let queued = pending.iter().map(|signal| (native_id(signal.command_id), signal.node.as_str(), signal.text.as_str())).collect::<Vec<_>>();
    let first_id = first["message_id"].as_str().ok_or("no first message id")?;
    let second_id = second["message_id"].as_str().ok_or("no second message id")?;
    assert_ne!(first_id, second_id);
    assert_eq!(queued.len(), 2);
    assert!(queued.iter().any(|(id, node, text)| id == first_id && *node == "writer" && *text == "repeat"));
    assert!(queued.iter().any(|(id, node, text)| id == second_id && *node == "writer" && *text == "repeat"));
    let ended = expect(&fixture, Method::DELETE, &path, None, StatusCode::OK).await?;
    assert_eq!(ended["status"], "ended");
    assert!(ended["ended_at"].is_string());
    assert_eq!(expect(&fixture, Method::GET, &path, None, StatusCode::OK).await?, ended);
    assert_eq!(expect(&fixture, Method::GET, &base, None, StatusCode::OK).await?["current_pair"], Value::Null);
    expect(&fixture, Method::DELETE, &path, None, StatusCode::CONFLICT).await?;
    expect(&fixture, Method::POST, &messages, Some(json!({"text":"late"})), StatusCode::CONFLICT).await?;
    assert_eq!(expect(&fixture, Method::POST, &messages, Some(body), StatusCode::ACCEPTED).await?, first);
    Ok(())
}

#[tokio::test]
async fn pairing_routes_scope_records_and_expose_incomplete_transcripts() -> TestResult {
    let fixture = Fixture::new().await?;
    let (run, _) = live_pair_stage(&fixture).await?;
    let base = format!("/api/v1/runs/{}/pair", id(&run));
    let pair = expect(&fixture, Method::POST, &base, Some(json!({"stage_id":"writer@1"})), StatusCode::OK).await?;
    let pair_id = pair["pair_id"].as_str().ok_or("no pair id")?;
    let root = format!("{base}/{pair_id}");
    let sent = expect(&fixture, Method::POST, &format!("{root}/messages"), Some(json!({"text":"Review the flags"})), StatusCode::ACCEPTED).await?;
    let transcript = format!("{root}/transcript");
    let page = expect(&fixture, Method::GET, &format!("{transcript}?limit=1"), None, StatusCode::OK).await?;
    assert_eq!(page["meta"]["complete"], false);
    assert_eq!(page["meta"]["has_more"], true);
    assert_eq!(page["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["data"][0]["system_message_kind"], "human_joined");
    let next = page["meta"]["next_since_seq"].as_i64().ok_or("no cursor")?;
    let page = expect(&fixture, Method::GET, &format!("{transcript}?since_seq={next}"), None, StatusCode::OK).await?;
    assert_eq!(page["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["data"][0]["message_id"], sent["message_id"]);
    assert_eq!(page["data"][0]["text"], "Review the flags");
    assert_eq!(page["meta"]["has_more"], false);
    expect(&fixture, Method::GET, &format!("{transcript}?limit=0"), None, StatusCode::BAD_REQUEST).await?;
    expect(&fixture, Method::GET, &format!("/api/v1/runs/{ABSENT}/pair/{pair_id}"), None, StatusCode::NOT_FOUND).await?;
    fixture.succeed(run.id).await?;
    let failed = expect(&fixture, Method::GET, &root, None, StatusCode::OK).await?;
    assert_eq!(failed["status"], "failed");
    assert!(failed["failure_reason"].is_string());
    assert_eq!(expect(&fixture, Method::GET, &base, None, StatusCode::OK).await?["current_pair"], Value::Null);
    expect(&fixture, Method::DELETE, &root, None, StatusCode::CONFLICT).await?;
    Ok(())
}

async fn seed_graph(fixture: &Fixture, run: &Run) -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::api_runs::blobs::{BlobStore, RunScope};
    use scarlett_runtime::api_runs::versions::{self, ProjectScope, WorkflowVersion};

    for migration in [
        include_str!("../../../../../../migrations/0120-api-workflow-versions.sql"),
        include_str!("../../../../../../migrations/0537-run-definition-models.sql"),
        include_str!("../../../../../../migrations/0130-api-blobs.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&fixture.pool).await?;
    }
    let version = versions::create(
        &fixture.pool,
        &ProjectScope::new("acme", fixture.project),
        &WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: [("workflow.yaml".to_owned(), concat!(
                "version: scarlett/v1\nname: Frozen Contract Graph\nwhen:\n  manual: {}\nsteps:\n",
                "  - id: frozen_first\n    step: noop\n  - id: frozen_second\n    step: noop\n",
            ).to_owned())].into(),
            workflow_dependencies: Default::default(),
        },
    ).await?;
    let project_key = fixture.project.to_string();
    BlobStore::new(fixture.pool.clone()).write(
        RunScope::new("acme", &project_key, run.id), &version.canonical_bytes,
    ).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_definitions
            (org,project_id,run_id,workflow_version_id,workflow_name,workflow_slug,entrypoint,
             source,graph_name,node_count,edge_count,title,target,environment_id,native_run_id,
             started_at,request_digest)
         SELECT org,$1,$2,$3,'Unfrozen name','unfrozen','workflow.yaml',$4,'unfrozen',1,0,title,
                jsonb_build_object('kind','none'),'default',run_id,created_at,request_digest
         FROM public.scarlett_api_runs WHERE org='acme' AND project_id=$5 AND run_id=$6",
    )
    .bind(fixture.project).bind(id(run)).bind(&version.id.as_bytes()[..]).bind(SOURCE)
    .bind(project_key).bind(run.id).execute(&fixture.pool).await?;
    Ok(())
}

async fn request_graph(
    fixture: &Fixture, path: &str, project: Uuid, credential: &str,
) -> Result<Response, Box<dyn Error>> {
    Ok(fixture.app.clone().oneshot(Request::builder()
        .method(Method::GET).uri(path)
        .extension(crate::connection_metadata::loopback())
        .header(header::HOST, "localhost:4111")
        .header(header::ORIGIN, "http://localhost:4111")
        .header(header::AUTHORIZATION, credential)
        .header(ProjectScope::HEADER, project.to_string())
        .body(Body::empty())?).await?)
}

#[tokio::test]
async fn mounted_run_graph_only_renders_the_authorized_frozen_bundle() -> TestResult {
    let fixture = Fixture::new().await?;
    let run = fixture.start("graph-scope", "Graph scope").await?;
    seed_graph(&fixture, &run).await?;
    let path = format!("/api/v1/runs/{}/graph?direction=TB", id(&run));
    let other = Uuid::new_v4();
    sqlx::query("INSERT INTO projects VALUES ($1,'acme','user','other',now(),now())")
        .bind(other).execute(&fixture.pool).await?;
    CredentialStore::new(fixture.pool.clone()).insert(NewCredential {
        id: Uuid::new_v4(), token: "graph-both-projects", kind: CredentialKind::Token,
        org_id: "acme", user_id: "user", project_ids: &[fixture.project, other],
        default_project_id: None, run_id: None, sandbox_inventory: false, run_tools: false,
        expires_at: Timestamp::now().checked_add(1.hours())?, created_at: Timestamp::now(),
    }).await?;
    let credential = "Bearer graph-both-projects";
    let response = request_graph(&fixture, &path, fixture.project, credential).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/svg+xml");
    let svg = to_bytes(response.into_body(), 16_384).await?;
    let svg = std::str::from_utf8(&svg)?;
    assert!(svg.contains("Frozen Contract Graph"));
    assert!(svg.contains("frozen_first"));
    assert!(svg.contains("frozen_second"));
    assert!(svg.contains("<line "));
    let response = request_graph(&fixture, &path, other, credential).await?;
    let (status, body) = decode(response).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], "Graph not found.");
    let denied = request_graph(&fixture, &path, fixture.project, "Bearer invalid").await?;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

async fn decode(response: Response) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4_718_592).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, body))
}

fn id(run: &Run) -> String {
    RunId::from_u128(run.id.as_u128()).to_string()
}

fn native_id(run: Uuid) -> String {
    RunId::from_u128(run.as_u128()).to_string()
}

async fn expect(
    fixture: &Fixture,
    method: Method,
    uri: &str,
    body: Option<Value>,
    status: StatusCode,
) -> Result<Value, Box<dyn Error>> {
    let (actual, body) = fixture.send(method, uri, body).await?;
    assert_eq!(actual, status, "{uri}: {body}");
    Ok(body)
}

#[tokio::test]
async fn mounted_context_window_returns_project_scoped_stage_state() -> TestResult {
    let fixture = Fixture::new().await?;
    let run = fixture.start("context-stage", "context stage").await?;
    let mut tx = fixture.pool.begin().await?;
    scarlett_runtime::flow::owner::release(
        &mut tx, &fixture.project.to_string(), run.id,
        scarlett_runtime::flow::owner::HoldReason::Submitted,
        &scarlett_runtime::api_runs::control::Actor::User("user".into()),
    ).await?;
    tx.commit().await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(fixture.project.to_string()).bind(run.id).fetch_one(&fixture.pool).await?;
    let mut owner = owner::Owner::new(fixture.pool.clone(), "context-owner".into(), "context-machine".into(), owner::StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    for _ in 0..8 { owner.tick().await?; }
    let path = format!("/api/v1/runs/{}/stages/done%401/context-window", id(&run));
    let body = expect(&fixture, Method::GET, &path, None, StatusCode::OK).await?;
    assert_eq!(body["stage_id"], "done@1");
    assert_eq!(body["available"], false);
    assert_eq!(body["unavailable_reason"], "not_agent_stage");
    expect(&fixture, Method::POST, &path, None, StatusCode::METHOD_NOT_ALLOWED).await?;
    let absent = format!("/api/v1/runs/{}/stages/missing%401/context-window", id(&run));
    expect(&fixture, Method::GET, &absent, None, StatusCode::NOT_FOUND).await?;
    Ok(())
}

#[tokio::test]
async fn every_run_operation_uses_the_full_mounted_production_router() -> TestResult {
    let fixture = Fixture::new().await?;
    let child = fixture.start("child", "child").await?;
    let parent = fixture.start("parent", "parent").await?;
    let disposable = fixture.start("disposable", "disposable").await?;
    let child_id = id(&child);
    let parent_id = id(&parent);
    let disposable_id = id(&disposable);
    fixture.succeed(child.id).await?;
    fixture.succeed(parent.id).await?;
    fixture.succeed(disposable.id).await?;

    let body = expect(
        &fixture,
        Method::GET,
        "/api/v1/runs?include_archived=true",
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["meta"]["total"], json!(3));
    let body = expect(
        &fixture,
        Method::GET,
        &format!("/api/v1/runs/resolve?selector={child_id}"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["id"], json!(child_id));
    let body = expect(
        &fixture,
        Method::GET,
        &format!("/api/v1/runs/{child_id}"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["title"], json!("child"));
    assert_eq!(body["created_by"], Value::Null);
    assert_eq!(body["workflow"]["node_count"], json!(1));
    assert_eq!(body["workflow"]["edge_count"], json!(0));
    assert_eq!(body["workflow"]["graph_name"], Value::Null);
    assert_eq!(body["automation"], Value::Null);
    assert!(body["timestamps"]["started_at"].is_string());
    let body = expect(
        &fixture,
        Method::PATCH,
        &format!("/api/v1/runs/{child_id}"),
        Some(json!({"title": "renamed"})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["title"], json!("renamed"));
    assert_eq!(
        expect(
            &fixture,
            Method::GET,
            &format!("/api/v1/runs/{child_id}/settings"),
            None,
            StatusCode::OK,
        )
        .await?,
        json!({})
    );
    let body = expect(
        &fixture,
        Method::PUT,
        &format!("/api/v1/runs/{child_id}/parent"),
        Some(json!({"parent_id": parent_id})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["parent_id"], json!(parent_id));
    let body = expect(
        &fixture,
        Method::DELETE,
        &format!("/api/v1/runs/{child_id}/parent"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(body.get("parent_id").is_none());
    let body = expect(
        &fixture,
        Method::POST,
        &format!("/api/v1/runs/{child_id}/archive"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["lifecycle"]["archived"], json!(true));
    let body = expect(
        &fixture,
        Method::POST,
        &format!("/api/v1/runs/{child_id}/unarchive"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["lifecycle"]["archived"], json!(false));

    let body = expect(
        &fixture,
        Method::POST,
        "/api/v1/runs/archive",
        Some(json!({"run_ids": [child_id]})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["results"][0]["outcome"], json!("archived"));
    let body = expect(
        &fixture,
        Method::POST,
        "/api/v1/runs/archive",
        Some(json!({"run_ids": [child_id]})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["results"][0]["outcome"], json!("already_archived"));
    let body = expect(
        &fixture,
        Method::POST,
        "/api/v1/runs/unarchive",
        Some(json!({"run_ids": [child_id]})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["results"][0]["outcome"], json!("unarchived"));

    let native = owner::start_yaml_with_id(
        &fixture.pool,
        &fixture.project.to_string(),
        "native-only",
        SOURCE,
        json!({}),
        None,
        None,
    )
    .await?;
    let body = expect(
        &fixture,
        Method::POST,
        "/api/v1/runs/delete",
        Some(json!({"run_ids": [native_id(native), ABSENT]})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(body["results"][0]["outcome"], json!("error"));
    assert_eq!(body["results"][1]["outcome"], json!("already_absent"));
    expect(
        &fixture,
        Method::DELETE,
        &format!("/api/v1/runs/{disposable_id}"),
        None,
        StatusCode::NO_CONTENT,
    )
    .await?;

    expect(&fixture, Method::GET, "/runs", None, StatusCode::NOT_FOUND).await?;
    let body = expect(
        &fixture,
        Method::POST,
        "/api/v1/runs",
        Some(json!({})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    assert_eq!(body["errors"][0]["code"], json!("run_intent_invalid"));
    for suffix in ["artifacts", "terminal"] {
        expect(
            &fixture,
            Method::GET,
            &format!("/api/v1/runs/{child_id}/{suffix}"),
            None,
            StatusCode::NOT_IMPLEMENTED,
        )
        .await?;
    }
    let body = expect(
        &fixture,
        Method::GET,
        &format!("/api/v1/runs/{child_id}/sandbox"),
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(
        body["errors"][0]["detail"],
        json!("Run sandbox was not created.")
    );
    Ok(())
}
