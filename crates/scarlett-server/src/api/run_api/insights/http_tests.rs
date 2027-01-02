use crate::units::contract::principal::{ApiPrincipal, PrincipalKind};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use super::runs_tests::{add_receipt, add_run, add_step, install_api_runs, seed_run_parents};
use super::test_db::{connect, create, install_runtime, options, MIGRATION};
use super::{InsightsState, Scope, routes};

const QUERIES: &str = "/api/v1/insights/queries";
const EXECUTE: &str = "/api/v1/insights/execute";
const HISTORY: &str = "/api/v1/insights/history";

async fn add_project(pool: &PgPool, org: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ($1, $2, 'test', 'test', now(), now())",
    )
    .bind(id)
    .bind(org)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn mounted() -> (Router, Uuid, Uuid) {
    let (app, first, second, _) = mounted_with_pool().await;
    (app, first, second)
}

async fn mounted_with_pool() -> (Router, Uuid, Uuid, PgPool) {
    let name = create(None).await;
    let pool = connect(options().database(&name), 4).await;
    sqlx::raw_sql(include_str!("../../../../../../migrations/whole-schema-projects-runs.sql"))
        .execute(&pool).await.unwrap();
    sqlx::raw_sql(MIGRATION).execute(&pool).await.unwrap();
    install_runtime(&pool).await;
    let first = add_project(&pool, "org-1").await;
    let second = add_project(&pool, "org-2").await;
    let app = routes(InsightsState::postgres(pool.clone()))
        .layer(axum::middleware::from_fn(crate::units::contract::dispatch))
        .layer(axum::middleware::from_fn(
            move |mut request: Request<Body>, next: Next| async move {
                let selected = request
                    .headers()
                    .get("x-scarlett-project")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| Uuid::parse_str(value).ok());
                let org = if selected == Some(second) {
                    "org-2"
                } else {
                    "org-1"
                };
                let allowed = if selected == Some(first) {
                    vec![first]
                } else if selected == Some(second) {
                    vec![second]
                } else {
                    Vec::new()
                };
                request.extensions_mut().insert(ApiPrincipal::new(
                    org,
                    "user",
                    allowed,
                    selected,
                    PrincipalKind::Token {
                        credential_id: Uuid::new_v4(),
                    },
                ));
                Ok::<Response, std::convert::Infallible>(next.run(request).await)
            },
        ));
    (app, first, second, pool)
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri);
    if let Some(project) = project {
        request = request.header("x-scarlett-project", project);
    }
    let body = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

async fn assert_error(
    app: &Router,
    (method, uri, project, body): (&str, &str, Option<&str>, Option<Value>),
    expected: (StatusCode, &str),
) {
    let (status, answer) = send(app, method, uri, project, body).await;
    let error = &answer["errors"][0];
    assert_eq!(
        (status, error["code"].as_str().unwrap_or_default()),
        expected,
        "{method} {uri}: {answer}"
    );
    assert_eq!(error["status"], expected.0.as_u16().to_string());
    assert!(answer["request_id"].is_string());
}

async fn assert_project_rules(app: &Router, method: &str, uri: &str) {
    let unknown = Uuid::new_v4().to_string();
    for (project, status, code) in [
        (None, StatusCode::BAD_REQUEST, "project_required"),
        (
            Some("not-a-uuid"),
            StatusCode::NOT_FOUND,
            "project_not_found",
        ),
        (
            Some(unknown.as_str()),
            StatusCode::NOT_FOUND,
            "project_not_found",
        ),
    ] {
        assert_error(app, (method, uri, project, None), (status, code)).await;
    }
}

async fn saved(app: &Router, project: &str) -> String {
    let body = json!({"name": "Runs", "sql": "SELECT 1"});
    let (status, answer) = send(app, "POST", QUERIES, Some(project), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    answer["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn create_saved_query_over_http() {
    let (app, first, _) = mounted().await;
    let first = first.to_string();
    let body = json!({"name": "Runs", "sql": "SELECT 1"});
    let (status, answer) = send(&app, "POST", QUERIES, Some(&first), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        (&answer["name"], &answer["sql"]),
        (&json!("Runs"), &json!("SELECT 1"))
    );
    assert!(answer["created_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(answer["created_at"], answer["updated_at"]);
    assert_project_rules(&app, "POST", QUERIES).await;
    for body in [
        None,
        Some(json!({"name": "x"})),
        Some(json!({"name": " ", "sql": "SELECT 1"})),
        Some(json!({"name": "x", "sql": ""})),
    ] {
        let request = ("POST", QUERIES, Some(first.as_str()), body);
        assert_error(&app, request, (StatusCode::BAD_REQUEST, "bad_request")).await;
    }
}

#[tokio::test]
async fn list_saved_queries_over_http() {
    let (app, first, second) = mounted().await;
    let (first, second) = (first.to_string(), second.to_string());
    let id = saved(&app, &first).await;
    saved(&app, &first).await;
    let uri = format!("{QUERIES}?page[limit]=1");
    let (status, answer) = send(&app, "GET", &uri, Some(&first), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["data"].as_array().unwrap().len(), 1);
    assert_eq!(answer["data"][0]["id"], json!(id));
    assert_eq!(answer["meta"]["has_more"], true);
    let (status, other) = send(&app, "GET", QUERIES, Some(&second), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(other, json!({"data": [], "meta": {"has_more": false}}));
    assert_project_rules(&app, "GET", QUERIES).await;
}

#[tokio::test]
async fn get_saved_query_over_http() {
    let (app, first, second) = mounted().await;
    let (first, second) = (first.to_string(), second.to_string());
    let uri = format!("{QUERIES}/{}", saved(&app, &first).await);
    let (status, answer) = send(&app, "GET", &uri, Some(&first), None).await;
    assert_eq!((status, &answer["name"]), (StatusCode::OK, &json!("Runs")));
    let foreign = ("GET", uri.as_str(), Some(second.as_str()), None);
    assert_error(&app, foreign, (StatusCode::NOT_FOUND, "not_found")).await;
    assert_project_rules(&app, "GET", &uri).await;
}

#[tokio::test]
async fn update_saved_query_over_http() {
    let (app, first, second) = mounted().await;
    let (first, second) = (first.to_string(), second.to_string());
    let uri = format!("{QUERIES}/{}", saved(&app, &first).await);
    let body = json!({"name": "New", "sql": "SELECT 2"});
    let foreign = (
        "PUT",
        uri.as_str(),
        Some(second.as_str()),
        Some(body.clone()),
    );
    assert_error(&app, foreign, (StatusCode::NOT_FOUND, "not_found")).await;
    let (status, answer) = send(&app, "PUT", &uri, Some(&first), Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&answer["name"], &answer["sql"]),
        (&json!("New"), &json!("SELECT 2"))
    );
    let invalid = ("PUT", uri.as_str(), Some(first.as_str()), Some(json!({})));
    assert_error(&app, invalid, (StatusCode::BAD_REQUEST, "bad_request")).await;
    assert_project_rules(&app, "PUT", &uri).await;
}

#[tokio::test]
async fn delete_saved_query_over_http() {
    let (app, first, second) = mounted().await;
    let (first, second) = (first.to_string(), second.to_string());
    let uri = format!("{QUERIES}/{}", saved(&app, &first).await);
    let foreign = ("DELETE", uri.as_str(), Some(second.as_str()), None);
    assert_error(&app, foreign, (StatusCode::NOT_FOUND, "not_found")).await;
    let (status, answer) = send(&app, "DELETE", &uri, Some(&first), None).await;
    assert_eq!((status, answer), (StatusCode::NO_CONTENT, Value::Null));
    let gone = ("DELETE", uri.as_str(), Some(first.as_str()), None);
    assert_error(&app, gone, (StatusCode::NOT_FOUND, "not_found")).await;
    assert_project_rules(&app, "DELETE", &uri).await;
}

#[tokio::test]
async fn execute_query_over_http() {
    let (app, first, _) = mounted().await;
    let first = first.to_string();
    let body = json!({"sql": "SELECT 1 AS n, 'x' AS s"});
    let (status, answer) = send(&app, "POST", EXECUTE, Some(&first), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["columns"], json!(["n", "s"]));
    assert_eq!(answer["rows"], json!([[1, "x"]]));
    assert_eq!(answer["row_count"], 1);
    assert!(answer["elapsed"].is_number());
    assert!(answer.get("truncated").is_none());
    for sql in [
        "SELECT pg_sleep(1)",
        "SELECT 1; SELECT 2",
        "SELECT 1 / 0",
        "",
    ] {
        let request = (
            "POST",
            EXECUTE,
            Some(first.as_str()),
            Some(json!({"sql": sql})),
        );
        assert_error(&app, request, (StatusCode::BAD_REQUEST, "bad_request")).await;
    }
    assert_project_rules(&app, "POST", EXECUTE).await;
}

#[tokio::test]
async fn list_query_history_over_http() {
    let (app, first, second) = mounted().await;
    let (first, second) = (first.to_string(), second.to_string());
    for sql in ["SELECT 1", "SELECT 2"] {
        send(
            &app,
            "POST",
            EXECUTE,
            Some(&first),
            Some(json!({"sql": sql})),
        )
        .await;
    }
    let (status, answer) = send(&app, "GET", HISTORY, Some(&first), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["data"][0]["sql"], "SELECT 2");
    assert_eq!(answer["data"][1]["row_count"], 1);
    assert!(
        answer["data"][0]["timestamp"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
    let (_, other) = send(&app, "GET", HISTORY, Some(&second), None).await;
    assert_eq!(other["data"], json!([]));
    assert_project_rules(&app, "GET", HISTORY).await;
}

#[tokio::test]
async fn usage_operations_answer_from_existing_surface() {
    let (app, first, _) = mounted().await;
    let project = first.to_string();
    let (status, answer) = send(&app, "GET", "/api/v1/usage", Some(&project), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["totals"]["runs"], 0);
    let (status, answer) = send(
        &app,
        "GET",
        "/api/v1/runs/01JFB150000000000000000000/usage",
        Some(&project),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
}

#[tokio::test]
async fn saved_query_pagination_over_http() {
    let (app, first, _) = mounted().await;
    let project = first.to_string();
    let first_id = saved(&app, &project).await;
    let second_id = saved(&app, &project).await;
    let uri = format!("{QUERIES}?page[limit]=1&page[offset]=1");
    let (status, answer) = send(&app, "GET", &uri, Some(&project), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["data"].as_array().unwrap().len(), 1);
    assert_eq!(answer["data"][0]["id"], json!(second_id));
    assert_ne!(answer["data"][0]["id"], json!(first_id));
    assert_eq!(answer["meta"]["has_more"], false);
    let uri = format!("{QUERIES}?page%5Blimit%5D=1&page%5Boffset%5D=0");
    let (status, answer) = send(&app, "GET", &uri, Some(&project), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["data"][0]["id"], json!(first_id));
    assert_eq!(answer["meta"]["has_more"], true);
}

#[tokio::test]
async fn usage_hides_runs_of_a_project_in_the_same_org() {
    let (app, first, _, pool) = mounted_with_pool().await;
    let other = add_project(&pool, "org-1").await;
    seed_run_parents(&pool).await;
    install_api_runs(&pool).await;
    let allowed = Scope {
        org_id: "org-1".into(),
        project_id: first,
    };
    let foreign = Scope {
        org_id: "org-1".into(),
        project_id: other,
    };
    let own_run = add_run(
        &pool,
        &allowed,
        "build",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step(&pool, &allowed, own_run, 1, 0, "propose", "done").await;
    add_receipt(
        &pool,
        own_run,
        1,
        0,
        Some("embedded"),
        Some("model-a"),
        Some((8, 5, 0, 0, 0, 0)),
        Some("2026-12-01T00:00:00Z"),
        Some(2),
        None,
    )
    .await;
    let foreign_run = add_run(
        &pool,
        &foreign,
        "secret",
        "success",
        "2026-12-01T00:00:00Z",
        Some(60),
    )
    .await;
    add_step(&pool, &foreign, foreign_run, 1, 0, "secret", "done").await;
    add_receipt(
        &pool,
        foreign_run,
        1,
        0,
        Some("embedded"),
        Some("model-secret"),
        Some((1000, 1000, 0, 0, 0, 0)),
        Some("2026-12-01T00:00:00Z"),
        Some(1),
        None,
    )
    .await;
    let project = first.to_string();
    let (status, answer) = send(&app, "GET", "/api/v1/usage", Some(&project), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["totals"]["runs"], 1);
    assert_eq!(answer["totals"]["usage"]["tokens"]["input"], 8);
    assert_eq!(answer["by_model"].as_array().unwrap().len(), 1, "{answer}");
    assert_eq!(answer["by_model"][0]["model"]["model_id"], json!("model-a"));
    let foreign_project = other.to_string();
    assert_error(
        &app,
        ("GET", "/api/v1/usage", Some(&foreign_project), None),
        (StatusCode::NOT_FOUND, "project_not_found"),
    )
    .await;
    let id = scarlett_runtime::api_runs::uuid_to_ulid(foreign_run).to_string();
    let uri = format!("/api/v1/runs/{id}/usage");
    assert_error(
        &app,
        ("GET", uri.as_str(), Some(&project), None),
        (StatusCode::NOT_FOUND, "not_found"),
    )
    .await;
    let missing = "/api/v1/runs/01JFB150000000000000000000/usage";
    assert_error(
        &app,
        ("GET", missing, Some(&project), None),
        (StatusCode::NOT_FOUND, "not_found"),
    )
    .await;
    let own = scarlett_runtime::api_runs::uuid_to_ulid(own_run).to_string();
    let uri = format!("/api/v1/runs/{own}/usage");
    let (status, answer) = send(&app, "GET", &uri, Some(&project), None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["totals"]["usage"]["tokens"]["input"], 8);
}
