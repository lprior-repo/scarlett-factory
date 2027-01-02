use super::*;
use crate::fresh_schema::tests::Lab;
use crate::units::agent_controller::test_support::storage_at;
use crate::units::contract::{ApiPrincipal, OPERATIONS, sample_path};
use std::sync::{Arc,atomic::{AtomicUsize,Ordering}};
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, header};
use serde_json::{Value, json};
use tower::ServiceExt;

type Error = Box<dyn std::error::Error>;

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    scope: ProjectScope,
    body: Value,
) -> Result<(StatusCode, Value), Error> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .header("host", "localhost:4111")
                .header("origin", "http://localhost:4111")
                .extension(crate::connection_metadata::ConnectionMetadata::new(
                    ([127, 0, 0, 1], 12345).into(),
                    ([127, 0, 0, 1], 4111).into(),
                ))
                .header("x-scarlett-project", scope.project_id().to_string())
                .extension(ApiPrincipal::local(
                    vec![scope.project_id()],
                    Some(scope.project_id()),
                ))
                .extension(scope)
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn mounted_pull_requests_reject_bad_inputs() -> Result<(), Error> {
    let app = crate::units::test_app(storage_at("postgres://127.0.0.1:1/probe"));
    let scope = ProjectScope::new("local", Uuid::new_v4());
    let operations: Vec<_> = OPERATIONS
        .iter()
        .filter(|op| op.slice == "FB09")
        .copied()
        .collect();
    assert_eq!(operations.len(), 9);
    for op in &operations {
        let path = sample_path(op.path).replace("/github/value/", "/github/bad!/");
        if op.operation == "receiveGithubWebhook" {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .extension(crate::connection_metadata::loopback())
                        .method(op.method)
                        .uri(path)
                        .header("x-hub-signature-256", format!("sha256={}", "0".repeat(64)))
                        .body(Body::from("invalid JSON"))?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        } else {
            let (status, body) = call(
                &app,
                op.method,
                &path,
                scope.clone(),
                json!({"html_url":"https://github.com/octo/repo/pull/4"}),
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{} {body}", op.operation);
            let detail = if op.operation == "getGithubRepo" {
                "Invalid GitHub repository."
            } else {
                "Invalid run id."
            };
            assert_eq!(body["errors"][0]["detail"], detail);
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_pull_requests_scope_writes_reconcile_lost_replies_and_apply_webhooks() -> Result<(), Error> {
    let Some(lab) = Lab::open("run_pull_links").await? else {
        return Ok(());
    };
    let mut storage = storage_at("postgres://127.0.0.1:1/probe");
    storage.pool = lab.pool.clone();
    storage.github_webhook_secret = "pull_requests-test-key".to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    storage.github_token = Some(std::sync::Arc::new(
        crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(
            listener.local_addr()?,
        )?,
    ));
    crate::units::router::ensure_github_project_schema(&lab.pool).await.map_err(|e| std::io::Error::other(e.to_string()))?;
    let remote = Arc::new(Remote::default());
    let upstream = Router::new()
        .fallback(upstream_request)
        .with_state(remote.clone());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await });
    let app = crate::units::test_app(storage);
    let scope = ProjectScope::new("local", Uuid::new_v4());
    let project = scope.project_id().to_string();
    let id = Uuid::new_v4();
    let path = format!(
        "/api/v1/runs/{}/pull_request",
        RunId::from_u128(id.as_u128())
    );
    let creation = format!("{path}/creation");
    let repo = "/api/v1/repos/github/octo/repo";
    let digest = vec![3_u8; 32];
    sqlx::query("INSERT INTO flow.graph(digest,source,body) VALUES ($1,'finish: done', $2)")
        .bind(&digest)
        .bind(vec![1_u8])
        .execute(&lab.pool)
        .await?;
    sqlx::query("INSERT INTO flow.run(run_id,shard,project_id,start_key,graph_digest,engine_version) VALUES ($1,0,$2,'pull_requests',$3,1)").bind(id).bind(&project).bind(&digest).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_runs(org,project_id,run_id,request_digest,title) VALUES ('local',$1,$2,$3,'links')").bind(&project).bind(id).bind(&digest).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_pull_requests(org_id,project_id,run_id,state,status,creation_id,model,force,requested_at,updated_at) VALUES ('local',$1,$2,'creation','pending','request-4','test',false,now(),now())").bind(&project).bind(id).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','pull_requests',now(),now())").bind(scope.project_id()).execute(&lab.pool).await?;
    let installation = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO source_control_installations(id,integration_id,org_id,connected_by_user_id,external_id,account_name,account_type,provider_metadata,created_at) VALUES ($1,'github','local','local','7101','octo','Organization','{}',now())").bind(installation).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO source_control_repositories(id,installation_id,external_id,slug,provider_metadata,created_at,updated_at) VALUES ($1,$2,'9901','octo/repo','{}',now(),now())").bind(repository).bind(installation.to_string()).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO factory_project_source_control_connections(id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at) VALUES ($1,$2,'github',$3,'local',now())").bind(connection).bind(&project).bind(installation.to_string()).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO factory_project_repositories(id,connection_id,repository_id,created_at,updated_at) VALUES (gen_random_uuid(),$1,$2,now(),now())").bind(connection.to_string()).bind(repository.to_string()).execute(&lab.pool).await?;
    let body = r#"{"installation":{"id":7101},"repository":{"id":9901},"org_id":"forged"}"#;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"pull_requests-test-key");
    let signature = hex::encode(ring::hmac::sign(&key, body.as_bytes()).as_ref());
    for (payload, expected) in [
        ("invalid", StatusCode::UNAUTHORIZED),
        (body, StatusCode::OK),
        (body, StatusCode::OK),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .extension(crate::connection_metadata::loopback())
                    .method("POST")
                    .uri("/api/v1/webhooks/github")
                    .header("x-hub-signature-256", format!("sha256={signature}"))
                    .header("x-github-delivery", "test-4")
                    .body(Body::from(payload))?,
            )
            .await?;
        assert_eq!(response.status(), expected);
    }
    let deliveries = sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.scarlett_api_github_webhook_deliveries WHERE org_id='local' AND project_id=$1 AND delivery_id='test-4'")
        .bind(&project).fetch_one(&lab.pool).await?;
    assert_eq!(deliveries, 1);
    let url = "https://github.com/octo/repo/pull/4";
    let payload = json!({"html_url":url});
    let expected = json!({"owner":"octo","repo":"repo","number":4,"html_url":url});
    assert_eq!(
        call(&app, "PUT", &path, scope.clone(), payload.clone()).await?,
        (StatusCode::OK, expected.clone())
    );
    for other in [
        ProjectScope::new("local", Uuid::new_v4()),
        ProjectScope::new("other", scope.project_id()),
    ] {
        for (method, target) in [
            ("GET", &path),
            ("PUT", &path),
            ("DELETE", &path),
            ("GET", &creation),
        ] {
            assert_eq!(
                call(&app, method, target, other.clone(), payload.clone())
                    .await?
                    .0,
                StatusCode::NOT_FOUND
            );
        }
        let (status, denied) = call(&app, "GET", repo, other, Value::Null).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(denied["accessible"], false);
        assert_eq!(denied["private"], Value::Null);
    }
    let (status, accessible) = call(&app, "GET", repo, scope.clone(), Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accessible["default_branch"], "trunk");
    assert_eq!(accessible["private"], true);
    assert_eq!(accessible["permissions"], json!({"push":true,"pull":true}));
    let (status, current) = call(&app, "GET", &path, scope.clone(), Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(current["data"]["link"], expected);
    assert_eq!(current["meta"]["details_unavailable_reason"], "not_found");
    let (status, pending) = call(&app, "GET", &creation, scope.clone(), Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pending["status"], "pending");
    assert_eq!(pending["id"], "request-4");
    assert_eq!(
        call(&app, "DELETE", &path, scope.clone(), Value::Null).await?,
        (StatusCode::OK, expected)
    );
    assert_eq!(call(&app,"GET",&path,scope.clone(),Value::Null).await?.1["errors"][0]["code"], "no_stored_record");
    assert_eq!(call(&app,"POST",&path,scope.clone(),json!({"force":false})).await?.0,StatusCode::FORBIDDEN);
    assert_eq!(remote.posts.load(Ordering::SeqCst),0);
    let other = ProjectScope::new("local",Uuid::new_v4());
    sqlx::query("INSERT INTO public.scarlett_api_run_pull_requests(org_id,project_id,run_id,state,status,creation_id,model,force,requested_at,updated_at) VALUES ('local',$1,$2,'creation','pending','other-request','test',false,now(),now())")
        .bind(other.project_id().to_string()).bind(id).execute(&lab.pool).await?;
    captured(&lab.pool,&project,id).await?;
    let preserved: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_run_pull_requests WHERE org_id='local' AND project_id=$1 AND run_id=$2 AND state='creation'")
        .bind(other.project_id().to_string()).bind(id).fetch_one(&lab.pool).await?;
    assert_eq!(preserved, 1);
    sqlx::query("INSERT INTO public.scarlett_api_run_pull_requests(org_id,project_id,run_id,state,status,creation_id,model,force,requested_at,updated_at,requested_by) VALUES ('local',$1,$2,'creation','pending','another-user-request','run-diff',false,now(),now(),'another-user')")
        .bind(&project).bind(id).execute(&lab.pool).await?;
    let (status, _) = call(&app,"POST",&path,scope.clone(),json!({"force":false})).await?;
    assert_eq!(status,StatusCode::FORBIDDEN);
    let (status, pending) = call(&app,"GET",&creation,scope.clone(),Value::Null).await?;
    assert_eq!(status,StatusCode::OK);
    assert_eq!(pending["status"],"pending");
    assert_eq!(pending["id"],"another-user-request");
    assert_eq!(remote.posts.load(Ordering::SeqCst),0);
    captured(&lab.pool,&project,id).await?;
    let permits = writes::ACTIVE.acquire_many(8).await?;
    let (status, _) = call(&app,"POST",&path,scope.clone(),json!({"force":false})).await?;
    assert_eq!(status,StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = call(&app,"POST",&path,scope.clone(),json!({"force":false})).await?;
    assert_eq!(status,StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(remote.posts.load(Ordering::SeqCst),0);
    sqlx::query("WITH replacement AS (UPDATE factory_project_source_control_connections
        SET id=gen_random_uuid() WHERE id=$1 RETURNING id)
        UPDATE factory_project_repositories SET connection_id=replacement.id::text
        FROM replacement WHERE connection_id=$2")
        .bind(connection).bind(connection.to_string()).execute(&lab.pool).await?;
    drop(permits);
    let received = remote.received.load(Ordering::SeqCst);
    assert_eq!(call(&app,"POST",&path,scope.clone(),json!({"force":false})).await?.0,StatusCode::ACCEPTED);
    let rejected = tokio::time::timeout(std::time::Duration::from_secs(5),async {
        loop {
            let (_,record) = call(&app,"GET",&creation,scope.clone(),Value::Null).await?;
            if record["status"] != "pending" { break Ok::<_,Error>(record); }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }).await??;
    assert_eq!(rejected["status"], "failed", "{rejected}");
    assert_eq!(remote.received.load(Ordering::SeqCst), received);
    assert_eq!(remote.posts.load(Ordering::SeqCst),0);
    captured(&lab.pool,&project,id).await?;
    let merge = format!("{path}/merge");
    let close = format!("{path}/close");
    for target in [&path,&merge,&close] {
        assert_eq!(call(&app,"POST",target,other.clone(),json!({"force":false,"method":"merge"})).await?.0,StatusCode::NOT_FOUND);
    }
    let (status,accepted) = call(&app,"POST",&path,scope.clone(),json!({"force":false})).await?;
    assert_eq!(status,StatusCode::ACCEPTED,"{accepted}");
    assert_eq!(accepted["status"],"pending");
    let saved = tokio::time::timeout(std::time::Duration::from_secs(5),async {
        loop {
            let (_,record) = call(&app,"GET",&creation,scope.clone(),Value::Null).await?;
            if record["status"] != "pending" { break Ok::<_,Error>(record); }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }).await??;
    assert_eq!(saved["id"],accepted["id"]);
    assert_eq!(saved["status"], "succeeded");
    assert_eq!(saved["pull_request"]["number"],7,"{saved}");
    assert_eq!(call(&app,"POST",&path,scope.clone(),json!({"force":true})).await?.0,StatusCode::CONFLICT);
    assert_eq!(remote.posts.load(Ordering::SeqCst),1);
    let method = json!({"method":"squash","expected_head_sha":REVIEWED_HEAD});
    for _ in 0..2 {
        let (status,result) = call(&app,"POST",&merge,scope.clone(),method.clone()).await?;
        assert_eq!(status,StatusCode::OK,"{result}");
        assert_eq!(result["method"],"squash");
        assert_eq!(result["number"],7);
    }
    assert_eq!(remote.merges.load(Ordering::SeqCst),1);
    for (slug,number,expected) in [("another/private",7,StatusCode::FORBIDDEN),("octo/repo",8,StatusCode::BAD_GATEWAY),("octo/repo",9,StatusCode::OK)] {
        let link = json!({"html_url":format!("https://github.com/{slug}/pull/{number}")});
        assert_eq!(call(&app,"PUT",&path,scope.clone(),link).await?.0,StatusCode::OK);
        let (status,response) = call(&app,"POST",&close,scope.clone(),Value::Null).await?;
        assert_eq!(status,expected,"{response}");
        if status==StatusCode::OK { assert_eq!(response["number"],9); }
    }
    assert_eq!(call(&app,"POST",&close,scope.clone(),Value::Null).await?.0,StatusCode::OK);
    assert_eq!(remote.closes.load(Ordering::SeqCst),2);
    let (status, details) = call(&app, "GET", &path, scope.clone(), Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(details["data"]["details"]["state"], "open");
    assert_eq!(details["data"]["details"]["head_sha"], REVIEWED_HEAD);
    for (delivery,state,date) in [("closed","closed","2026-03-02"),("closed","open","2026-03-03"),("late","open","2026-03-01")] {
        let body = json!({"installation":{"id":7101},"repository":{"id":9901},"pull_request":{"number":9,"state":state,"updated_at":format!("{date}T00:00:00Z")}}).to_string();
        let signature = hex::encode(ring::hmac::sign(&key,body.as_bytes()).as_ref());
        let response = app.clone().oneshot(Request::builder().method("POST").uri("/api/v1/webhooks/github")
            .extension(crate::connection_metadata::loopback())
            .header("x-hub-signature-256",format!("sha256={signature}")).header("x-github-delivery",delivery).body(Body::from(body))?).await?;
        assert_eq!(response.status(),StatusCode::OK);
    }
    assert_eq!(call(&app,"GET",&path,scope,Value::Null).await?.1["data"]["details"]["state"],"closed");
    assert_eq!(remote.unexpected.load(Ordering::SeqCst), 0, "unexpected GitHub request");
    assert_eq!(remote.received.load(Ordering::SeqCst), EXPECTED.len());
    server.abort();
    lab.finish().await
}

const REVIEWED_HEAD: &str = "abcd1234abcd1234abcd1234abcd1234abcd1234";
const MERGE_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const SEARCH: &str = "/repos/octo/repo/pulls?state=open&head=octo%3Awork&per_page=100&page=1";

#[derive(Clone, Copy)]
enum Exchange {
    Repo,
    Read(&'static str, &'static str),
    Find(bool),
    Open,
    Merge,
    Close(&'static str, StatusCode),
}

const EXPECTED: &[Exchange] = &[
    Exchange::Repo,
    Exchange::Read("/repos/octo/repo/pulls/4", "scarlett-factory"),
    Exchange::Find(false),
    Exchange::Open,
    Exchange::Find(true),
    Exchange::Read("/repos/octo/repo/pulls/7", "scarlett-server"),
    Exchange::Merge,
    Exchange::Read("/repos/octo/repo/pulls/7", "scarlett-server"),
    Exchange::Close("/repos/octo/repo/pulls/8", StatusCode::BAD_GATEWAY),
    Exchange::Read("/repos/octo/repo/pulls/8", "scarlett-server"),
    Exchange::Close("/repos/octo/repo/pulls/9", StatusCode::OK),
    Exchange::Read("/repos/octo/repo/pulls/9", "scarlett-factory"),
    Exchange::Read("/repos/octo/repo/pulls/9", "scarlett-factory"),
];

#[derive(Default)]
struct Remote {
    posts: AtomicUsize,
    merges: AtomicUsize,
    closes: AtomicUsize,
    received: AtomicUsize,
    unexpected: AtomicUsize,
}

impl Exchange {
    fn request(self) -> (Method, &'static str, &'static str, Option<Value>) {
        let writer = "scarlett-server";
        match self {
            Self::Repo => (Method::GET, "/repos/octo/repo", "scarlett-factory", None),
            Self::Read(path, agent) => (Method::GET, path, agent, None),
            Self::Find(_) => (Method::GET, SEARCH, writer, None),
            Self::Open => (Method::POST, "/repos/octo/repo/pulls", writer, Some(json!({
                "title":"links", "head":"work", "base":"trunk", "body":"links\n\n```diff\ndiff\n```\n"
            }))),
            Self::Merge => (Method::PUT, "/repos/octo/repo/pulls/7/merge", writer, Some(json!({
                "merge_method":"squash", "sha":REVIEWED_HEAD
            }))),
            Self::Close(path, _) => (Method::PATCH, path, writer, Some(json!({"state":"closed"}))),
        }
    }

    fn reply(self, remote: &Remote) -> Response {
        match self {
            Self::Repo => Json(json!({"default_branch":"trunk","private":true,
                "permissions":{"push":true,"pull":true}})).into_response(),
            Self::Find(false) => Json(json!([])).into_response(),
            Self::Find(true) => Json(json!([{"number":7,"html_url":"https://github.com/octo/repo/pull/7",
                "state":"open","head":{"ref":"work","sha":"abcd1234","repo":{"full_name":"octo/repo"}},
                "base":{"ref":"trunk"}}])).into_response(),
            Self::Open => {
                remote.posts.fetch_add(1, Ordering::SeqCst);
                StatusCode::BAD_GATEWAY.into_response()
            }
            Self::Read("/repos/octo/repo/pulls/4", _) => StatusCode::NOT_FOUND.into_response(),
            Self::Read(path, _) => detail(path.ends_with("/7") && remote.merges.load(Ordering::SeqCst) > 0),
            Self::Merge => {
                remote.merges.fetch_add(1, Ordering::SeqCst);
                StatusCode::BAD_GATEWAY.into_response()
            }
            Self::Close(_, status) => {
                remote.closes.fetch_add(1, Ordering::SeqCst);
                (status, Json(json!({"state":"closed"}))).into_response()
            }
        }
    }
}

fn detail(merged: bool) -> Response {
    Json(json!({"title":"links","state":if merged {"closed"} else {"open"},"merged":merged,"draft":false,
        "user":{"login":"octo"},"head":{"ref":"work","sha":REVIEWED_HEAD},"base":{"ref":"trunk"},
        "additions":1,"deletions":0,"changed_files":1,"merge_commit_sha":merged.then_some(MERGE_COMMIT),
        "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z"})).into_response()
}

async fn upstream_request(State(remote): State<Arc<Remote>>, incoming: Request<Body>) -> Response {
    let sequence = remote.received.fetch_add(1, Ordering::SeqCst);
    if let Some(exchange) = EXPECTED.get(sequence).copied()
        && request_matches(exchange, incoming).await
    {
        return exchange.reply(&remote);
    }
    remote.unexpected.fetch_add(1, Ordering::SeqCst);
    StatusCode::BAD_REQUEST.into_response()
}

async fn request_matches(exchange: Exchange, incoming: Request<Body>) -> bool {
    let (request, body) = incoming.into_parts();
    let (method, path, agent, json) = exchange.request();
    let header_matches = |name, expected| {
        let mut values = request.headers.get_all(name).iter();
        values.next().and_then(|value| value.to_str().ok()) == expected && values.next().is_none()
    };
    if request.method != method
        || request.uri.path_and_query().map(|uri| uri.as_str()) != Some(path)
        || !header_matches(header::AUTHORIZATION, Some("Bearer fixture-token"))
        || !header_matches(header::ACCEPT, Some("application/vnd.github+json"))
        || !header_matches(header::USER_AGENT, Some(agent))
        || !header_matches(header::CONTENT_TYPE, json.as_ref().map(|_| "application/json"))
    {
        return false;
    }
    let Ok(body) = to_bytes(body, 8_192).await else { return false; };
    match json {
        Some(expected) => serde_json::from_slice::<Value>(&body).is_ok_and(|actual| actual == expected),
        None => body.is_empty(),
    }
}

async fn captured(pool: &PgPool, project: &str, id: Uuid) -> Result<(),Error> {
    sqlx::query("DELETE FROM public.scarlett_api_run_pull_requests WHERE org_id='local' AND project_id=$1 AND run_id=$2 AND state='creation'").bind(project).bind(id).execute(pool).await?;
    sqlx::query("UPDATE flow.run SET status='success',finished_at=now() WHERE project_id=$1 AND run_id=$2").bind(project).bind(id).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_lineage(org_id,project_id,run_id,repository,base_branch,base_commit,run_branch) VALUES('local',$1,$2,'https://github.com/octo/repo.git','trunk','1234abcd','work') ON CONFLICT (org_id,project_id,run_id) DO NOTHING").bind(project).bind(id).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_blobs(hash,content,size) VALUES(repeat('a',64),'diff',4) ON CONFLICT (hash) DO NOTHING").execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_blob_owners(org,project_id,run_id,hash) VALUES('local',$1,$2,repeat('a',64)) ON CONFLICT (run_id,hash) DO NOTHING").bind(project).bind(id).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_changes(org,project_id,run_id,final_state,final_sha,final_diff_hash,concluded_at) VALUES('local',$1,$2,'captured','abcd1234',repeat('a',64),now()) ON CONFLICT (org,project_id,run_id) DO UPDATE SET final_state=EXCLUDED.final_state,final_sha=EXCLUDED.final_sha,final_diff_hash=EXCLUDED.final_diff_hash,concluded_at=EXCLUDED.concluded_at").bind(project).bind(id).execute(pool).await?;
    Ok(())
}
