use super::*;
use crate::fresh_schema::tests::Lab;
use crate::units::agent_controller::test_support::storage_at;
use crate::units::contract::{
    ApiPrincipal, OPERATIONS, State as Surface, sample_path, typed501_router_for,
};
use axum::body::{Body, to_bytes};
use axum::http::Request;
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
async fn mounted_pull_requests_rejects_bad_inputs_and_preserves_unserved_contracts()
-> Result<(), Error> {
    let app = crate::units::test_app(storage_at("postgres://127.0.0.1:1/probe"));
    let scope = ProjectScope::new("local", Uuid::new_v4());
    let operations: Vec<_> = OPERATIONS
        .iter()
        .filter(|op| op.slice == "FB09")
        .copied()
        .collect();
    assert_eq!(operations.len(), 9);
    let blocked = typed501_router_for(&operations);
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
        } else if op.state == Surface::Typed501 {
            let response = blocked
                .clone()
                .oneshot(
                    Request::builder()
                        .extension(crate::connection_metadata::loopback())
                        .method(op.method)
                        .uri(path)
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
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
async fn mounted_pull_requests_scopes_links_creation_and_repository_access() -> Result<(), Error> {
    let Some(lab) = Lab::open("fb09_links").await? else {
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
    let upstream = Router::new().route(
        "/repos/octo/repo",
        get(|| async { Json(json!({"default_branch":"trunk","private":true})) }),
    );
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
    let (_, current) = call(&app, "GET", &path, scope.clone(), Value::Null).await?;
    assert_eq!(current["data"]["link"], expected);
    assert_eq!(current["meta"]["details_unavailable_reason"], "not_found");
    let (_, pending) = call(&app, "GET", &creation, scope.clone(), Value::Null).await?;
    assert_eq!(pending["status"], "pending");
    assert_eq!(pending["id"], "request-4");
    assert_eq!(
        call(&app, "DELETE", &path, scope.clone(), Value::Null).await?,
        (StatusCode::OK, expected)
    );
    assert_eq!(
        call(&app, "GET", &path, scope, Value::Null).await?.1["errors"][0]["code"],
        "no_stored_record"
    );
    server.abort();
    lab.finish().await
}
