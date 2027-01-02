use super::*;
use axum::{Json, extract::Path, routing::get};
use std::sync::Arc;

const ORG: &str = "catalog-acme";
const EXTERNAL_ORG: &str = "catalog-other";
const SECOND: &str = "a6100000-0000-4000-8000-000000000002";
const FOREIGN: &str = "a6100000-0000-4000-8000-000000000003";
const ITEMS: &str = "/web/intake/items";
const IMPORT: &str = "/web/intake/items/import";
const BINDINGS: &str = "/web/intake/bindings";
const SLUG: &str = "catalog-acme/intake";
const TITLE: &str = "Persist the selected issue";

async fn session(fx: &Fixture, org: &str, project: &str) -> TestResult<String> {
    use crate::units::contract::{CredentialKind, CredentialStore, IssueCredential};
    let now = jiff::Timestamp::now();
    let projects = [uuid::Uuid::parse_str(project)?];
    let credential = CredentialStore::new(fx.pool.clone()).issue(IssueCredential {
        kind: CredentialKind::Session,
        org_id: org,
        user_id: "catalog-user",
        project_ids: &projects,
        default_project_id: Some(projects[0]),
        run_id: None,
        sandbox_inventory: false,
        run_tools: false,
        expires_at: now + jiff::Span::new().minutes(5),
        now,
    }).await?;
    Ok(format!("scarlett_session={}", credential.token))
}

async fn scoped(
    router: &Router, cookie: &str, project: &str, method: Method, path: &str, body: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method).uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", project)
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed(fx: &Fixture) -> TestResult {
    seed_catalog(&fx.pool).await?;
    sqlx::query("UPDATE projects SET org_id=$1 WHERE id::text=$2")
        .bind(ORG).bind(PROJECT).execute(&fx.pool).await?;
    sqlx::query("UPDATE source_control_installations SET org_id=$1 WHERE id::text=$2")
        .bind(ORG).bind(INSTALLATION).execute(&fx.pool).await?;
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at)
        VALUES ($1::uuid,$2,'catalog-user','Second',now(),now()),
               ($3::uuid,$4,'catalog-user','Other organisation',now(),now())")
        .bind(SECOND).bind(ORG).bind(FOREIGN).bind(EXTERNAL_ORG).execute(&fx.pool).await?;
    crate::units::intake_registry::seed_new_project(&fx.pool, ORG, PROJECT).await?;
    crate::units::intake_bootstrap::ensure(&fx.pool, ORG, PROJECT).await?;
    Ok(())
}

async fn link(router: &Router, fx: &Fixture, cookie: &str, project: &str) -> TestResult {
    let connection: String = sqlx::query_scalar("INSERT INTO factory_project_source_control_connections
        (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
        VALUES (gen_random_uuid(),$1,'github',$2,'catalog-user',now()) RETURNING id::text")
        .bind(project).bind(INSTALLATION).fetch_one(&fx.pool).await?;
    let path = format!("/web/factory/projects/{project}/source-control-connections/{connection}/repositories");
    let (status, reply) = scoped(router, cookie, project, Method::POST, &path,
        json!({"repositoryId":REPOSITORY,"selectIntake":true})).await?;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    Ok(())
}

#[tokio::test]
async fn signed_in_github_bindings_keep_both_projects_on_one_repository() -> TestResult {
    let fx = fixture().await?;
    let router = intake_router(&fx).await?;
    seed(&fx).await?;
    let first = session(&fx, ORG, PROJECT).await?;
    let second = session(&fx, ORG, SECOND).await?;
    for (project, cookie) in [(PROJECT, &first), (SECOND, &second)] {
        link(&router, &fx, cookie, project).await?;
        let (status, reply) = scoped(&router, cookie, project, Method::PUT, BINDINGS,
            json!({"integrationId":"github","sourceId":SLUG,"factoryProjectId":project})).await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    for (project, cookie) in [(PROJECT, &first), (SECOND, &second)] {
        let (status, reply) = scoped(&router, cookie, project, Method::GET, BINDINGS, Value::Null).await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["bindings"].as_array().map(Vec::len), Some(1), "{reply}");
        assert_eq!(reply["bindings"][0]["factoryProjectId"], project);
        assert_eq!(reply["bindings"][0]["sourceId"], SLUG);
    }
    Ok(())
}

fn issue() -> Value {
    json!({"number":731,"state":"open","title":TITLE,
        "html_url":"https://github.com/catalog-acme/intake/issues/731",
        "user":{"login":"fixture-reporter","type":"User"},"labels":[{"name":"bug"}]})
}

fn issue_import(number: u64) -> Value {
    json!({"sourceId":REPOSITORY,"number":number})
}

async fn github_router(fx: &Fixture) -> TestResult<(Router, tokio::task::AbortHandle)> {
    crate::units::intake_init::ensure_schema(&fx.pool).await.map_err(|error| error.to_string())?;
    let upstream = Router::new()
        .route("/repos/catalog-acme/intake/issues", get(|request: Request<Body>| async move {
            if request.uri().query() != Some("state=open&per_page=30&page=1")
                || request.headers().get(header::AUTHORIZATION).is_none_or(|value| value != "Bearer fixture-token") {
                return Err(StatusCode::BAD_REQUEST);
            }
            Ok(Json(json!([issue()])))
        }))
        .route("/repos/catalog-acme/intake/pulls", get(|request: Request<Body>| async move {
            if request.uri().query() != Some("state=open&per_page=30&page=1")
                || request.headers().get(header::AUTHORIZATION).is_none_or(|value| value != "Bearer fixture-token") {
                return Err(StatusCode::BAD_REQUEST);
            }
            Ok(Json(json!([])))
        }))
        .route("/repositories/61001/issues/{number}", get(|Path(number): Path<u64>, request: Request<Body>| async move {
            if request.headers().get(header::AUTHORIZATION).is_none_or(|value| value != "Bearer fixture-token") {
                return Err(StatusCode::BAD_REQUEST);
            }
            match number {
                731 => Ok(Json(issue())),
                732 => Err(StatusCode::SERVICE_UNAVAILABLE),
                _ => Err(StatusCode::NOT_FOUND),
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.session_repository_registered = true;
    storage.integrations = &["github"];
    storage.native_features = true;
    storage.github_token = Some(Arc::new(crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(address)?));
    let server = tokio::spawn(async move { let _ = axum::serve(listener, upstream).await; });
    Ok((crate::units::test_app(storage), server.abort_handle()))
}

async fn assert_isolation(router: &Router, fx: &Fixture) -> TestResult {
    let other = session(fx, EXTERNAL_ORG, FOREIGN).await?;
    let no_access = session(fx, ORG, SECOND).await?;
    for (cookie, project) in [(&other, PROJECT), (&no_access, PROJECT)] {
        let (status, body) = scoped(router, cookie, project, Method::GET, ITEMS, Value::Null).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, body) = scoped(router, cookie, project, Method::POST, IMPORT, issue_import(731)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    let (status, body) = scoped(router, &other, FOREIGN, Method::GET, ITEMS, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"], json!([]));
    let (status, body) = scoped(router, &other, FOREIGN, Method::POST, IMPORT, issue_import(731)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "source_not_found");
    Ok(())
}

#[tokio::test]
async fn signed_in_github_catalog_imports_linked_issue_once_and_rejects_other_projects() -> TestResult {
    let fx = fixture().await?;
    let (router, server) = github_router(&fx).await?;
    let result = exercise_import(&router, &fx).await;
    server.abort();
    result
}

async fn exercise_import(router: &Router, fx: &Fixture) -> TestResult {
    seed(fx).await?;
    let cookie = session(fx, ORG, PROJECT).await?;
    link(router, fx, &cookie, PROJECT).await?;
    let second = session(fx, ORG, SECOND).await?;
    link(router, fx, &second, SECOND).await?;
    assert_isolation(router, fx).await?;
    let (status, items) = scoped(router, &cookie, PROJECT, Method::GET, ITEMS, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{items}");
    assert_eq!(items["failures"], json!([]));
    assert_eq!(items["items"].as_array().map(Vec::len), Some(1));
    let entry = &items["items"][0];
    assert_eq!(entry["title"], TITLE);
    assert_eq!(entry["sourceId"], REPOSITORY);
    assert_eq!(entry["metadata"]["number"], 731);
    let import = || scoped(router, &cookie, PROJECT, Method::POST, IMPORT,
        json!({"sourceId":entry["sourceId"],"number":entry["metadata"]["number"]}));
    let (first, replay) = tokio::join!(import(), import());
    for response in [first?, replay?, import().await?] {
        assert_eq!(response, (StatusCode::OK, json!({"imported":true})));
    }
    let (status, body) = scoped(router, &cookie, PROJECT, Method::POST, IMPORT, issue_import(732)).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"], "github_fetch_failed");
    assert!(body["message"].as_str().is_some_and(|message| message.contains("GitHub")));
    let cards: Vec<(String, String, String)> = sqlx::query_as("SELECT b.org_id,b.factory_project_id,w.title
        FROM factory_board_items b JOIN factory_work_items w ON w.org_id=b.org_id
        AND w.factory_project_id=b.factory_project_id AND w.id::text=b.work_item_id
        JOIN factory_work_item_sources s ON s.org_id=b.org_id
        AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id
        WHERE s.source_key='github:issue:github:61001:issue:731'")
        .fetch_all(&fx.pool).await?;
    assert_eq!(cards, vec![(ORG.to_owned(), PROJECT.to_owned(), TITLE.to_owned())]);
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress
        WHERE org_id=$1 AND factory_project_id=$2 AND identity='91001:backlog:61001:731'")
        .bind(ORG).bind(PROJECT).fetch_one(&fx.pool).await?;
    assert_eq!(receipts, 1);
    Ok(())
}
