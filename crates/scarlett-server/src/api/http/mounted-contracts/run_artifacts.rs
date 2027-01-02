use super::*;
use crate::units::contract::principal::{CredentialKind, CredentialStore, NewCredential};
use jiff::Timestamp;
use sha2::{Digest, Sha256};
use ulid::Ulid;
use uuid::Uuid;

const ORG: &str = "run_artifacts-mounted";
const TOKEN: &str = "run_artifacts-mounted-token";
const WORKER_TOKEN: &str = "run_artifacts-mounted-worker-token";
const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

struct Mounted {
    router: Router,
    pool: sqlx::PgPool,
    run_id: Uuid,
    project: Uuid,
    foreign_project: Uuid,
    _fixture: Fixture,
}

async fn mounted() -> TestResult<Mounted> {
    let fixture = fixture().await?;
    let run_id = Uuid::new_v4();
    let project = Uuid::new_v4();
    let foreign_project = Uuid::new_v4();
    for (id, name) in [(project, "owned"), (foreign_project, "foreign")] {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
             VALUES ($1, $2, 'mounted-user', $3, now(), now())",
        )
        .bind(id)
        .bind(ORG)
        .bind(name)
        .execute(&fixture.pool)
        .await?;
    }
    let graph = scarlett_flow::graph::Graph {
        nodes: vec![scarlett_flow::graph::Node::new("verify")],
        entries: vec![scarlett_flow::graph::NodeId::new(0)],
        ..scarlett_flow::graph::Graph::default()
    };
    let graph = scarlett_flow::check(graph).map_err(|issues| format!("{issues:?}"))?;
    let graph_body = serde_json::to_vec(graph.graph())?;
    let digest = Sha256::digest(&graph_body);
    sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, '', $2)")
        .bind(digest.as_slice())
        .bind(graph_body)
        .execute(&fixture.pool)
        .await?;
    let shard = sqlx::query_scalar::<_, i16>(
        "WITH inserted AS (
             INSERT INTO flow.shard (shard, slot, engine_version)
             SELECT 0, 0, 1 WHERE NOT EXISTS (SELECT 1 FROM flow.shard)
             ON CONFLICT DO NOTHING RETURNING shard
         )
         SELECT shard FROM inserted
         UNION ALL
         SELECT shard FROM flow.shard ORDER BY shard LIMIT 1",
    )
    .fetch_one(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
         VALUES ($1, $2, $3, $4, $5, 1)",
    )
    .bind(run_id)
    .bind(shard)
    .bind(project.to_string())
    .bind(run_id.to_string())
    .bind(digest.as_slice())
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
         (org, project_id, run_id, request_digest, title) VALUES ($1, $2, $3, $4, 'mounted')",
    )
    .bind(ORG)
    .bind(project.to_string())
    .bind(run_id)
    .bind([0_u8; 32].as_slice())
    .execute(&fixture.pool)
    .await?;
    let projects = [project, foreign_project];
    let credentials = CredentialStore::new(fixture.pool.clone());
    for (token, kind, credential_run) in [
        (TOKEN, CredentialKind::Token, None),
        (WORKER_TOKEN, CredentialKind::Worker, Some(run_id)),
    ] {
        credentials
            .insert(NewCredential {
                id: Uuid::new_v4(),
                token,
                kind,
                org_id: ORG,
                user_id: "mounted-user",
                project_ids: &projects,
                default_project_id: Some(project),
                run_id: credential_run,
                sandbox_inventory: false,
                run_tools: false,
                expires_at: "2999-01-01T00:00:00Z".parse::<Timestamp>()?,
                created_at: Timestamp::now(),
            })
            .await?;
    }
    let router = router_for(&fixture).await?;
    Ok(Mounted {
        router,
        pool: fixture.pool.clone(),
        run_id,
        project,
        foreign_project,
        _fixture: fixture,
    })
}

fn operations(run_id: Uuid) -> [(Method, String, Option<Body>); 9] {
    let run = Ulid(run_id.as_u128()).to_string();
    let prefix = format!("/api/v1/runs/{run}");
    [
        (
            Method::PUT,
            format!("{prefix}/artifacts/content/{EMPTY_HASH}"),
            Some(Body::empty()),
        ),
        (Method::POST, format!("{prefix}/blobs"), Some(Body::empty())),
        (Method::GET, format!("{prefix}/blobs/{EMPTY_HASH}"), None),
        (Method::GET, format!("{prefix}/artifacts"), None),
        (Method::GET, format!("{prefix}/artifacts/download"), None),
        (Method::GET, format!("{prefix}/files"), None),
        (Method::GET, format!("{prefix}/commits"), None),
        (
            Method::GET,
            format!("{prefix}/stages/verify@1/artifacts"),
            None,
        ),
        (
            Method::GET,
            format!("{prefix}/stages/verify@1/artifacts/download?filename=out.txt&retry=1"),
            None,
        ),
    ]
}

fn request(
    method: Method,
    path: String,
    body: Option<Body>,
    project: Uuid,
    token: &str,
) -> TestResult<Request<Body>> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("x-scarlett-project", project.to_string());
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/octet-stream");
    }
    Ok(builder.body(body.unwrap_or_else(Body::empty))?)
}

#[tokio::test]
async fn every_run_artifacts_operation_reaches_its_scoped_production_handler() -> TestResult {
    let mounted = mounted().await?;
    for (method, path, body) in operations(mounted.run_id) {
        let operation = path.clone();
        let token = if method == Method::PUT {
            WORKER_TOKEN
        } else {
            TOKEN
        };
        let response = timeout(
            Duration::from_secs(30),
            mounted.router.clone().oneshot(request(
                method,
                path,
                body,
                mounted.foreign_project,
                token,
            )?),
        )
        .await
        .map_err(|error| format!("{operation}: {error}"))??;
        let status = response.status();
        assert!(
            response.headers().contains_key("x-request-id"),
            "{operation}"
        );
        let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{operation}: {body}");
        assert_eq!(body["errors"][0]["status"], "404", "{operation}");
        assert_eq!(body["errors"][0]["detail"], "Run not found.", "{operation}");
    }
    let captures = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.scarlett_api_artifact_captures WHERE run_id = $1",
    )
    .bind(mounted.run_id)
    .fetch_one(&mounted.pool)
    .await?;
    assert_eq!(captures, 0);
    Ok(())
}

#[tokio::test]
async fn empty_stage_history_lists_no_artifacts() -> TestResult {
    let mounted = mounted().await?;
    let run = Ulid(mounted.run_id.as_u128()).to_string();
    let response = mounted
        .router
        .clone()
        .oneshot(request(
            Method::GET,
            format!("/api/v1/runs/{run}/artifacts"),
            None,
            mounted.project,
            TOKEN,
        )?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["data"], Value::Array(Vec::new()));
    Ok(())
}

#[tokio::test]
async fn production_blob_and_capture_writes_use_the_owned_project() -> TestResult {
    let mounted = mounted().await?;
    let run = Ulid(mounted.run_id.as_u128()).to_string();
    let prefix = format!("/api/v1/runs/{run}");
    let blob = mounted
        .router
        .clone()
        .oneshot(request(
            Method::POST,
            format!("{prefix}/blobs"),
            Some(Body::from("mounted blob")),
            mounted.project,
            TOKEN,
        )?)
        .await?;
    assert_eq!(blob.status(), StatusCode::OK);
    let bytes = to_bytes(blob.into_body(), 64 * 1024).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    let hash = body["hash"].as_str().ok_or("blob hash missing")?;
    let read = mounted
        .router
        .clone()
        .oneshot(request(
            Method::GET,
            format!("{prefix}/blobs/{hash}"),
            None,
            mounted.project,
            TOKEN,
        )?)
        .await?;
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(read.into_body(), 1024).await?.as_ref(),
        b"mounted blob"
    );
    let capture = mounted
        .router
        .clone()
        .oneshot(request(
            Method::PUT,
            format!("{prefix}/artifacts/content/{EMPTY_HASH}"),
            Some(Body::empty()),
            mounted.project,
            WORKER_TOKEN,
        )?)
        .await?;
    assert_eq!(capture.status(), StatusCode::NO_CONTENT);
    let captures = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.scarlett_api_artifact_captures
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(ORG)
    .bind(mounted.project.to_string())
    .bind(mounted.run_id)
    .fetch_one(&mounted.pool)
    .await?;
    assert_eq!(captures, 1);
    Ok(())
}
