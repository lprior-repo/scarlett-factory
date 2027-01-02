use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};

use crate::runs::port::StoreError;
use crate::support::{
    A, B, FakeStore, GHOST, PROJECT_A, Who, app, app_as, call, call_with, id, seeded, send,
};

fn operations(run: &str) -> Vec<(Method, String, Option<Value>, StatusCode)> {
    let run_ids = json!({"run_ids": [run]});
    vec![
        (Method::GET, "/runs".into(), None, StatusCode::OK),
        (
            Method::GET,
            format!("/runs/resolve?selector={run}"),
            None,
            StatusCode::OK,
        ),
        (Method::GET, format!("/runs/{run}"), None, StatusCode::OK),
        (
            Method::PATCH,
            format!("/runs/{run}"),
            Some(json!({"title": "t"})),
            StatusCode::OK,
        ),
        (
            Method::PUT,
            format!("/runs/{run}/parent"),
            Some(json!({"parent_id": B})),
            StatusCode::OK,
        ),
        (
            Method::DELETE,
            format!("/runs/{run}/parent"),
            None,
            StatusCode::OK,
        ),
        (
            Method::POST,
            format!("/runs/{run}/archive"),
            None,
            StatusCode::OK,
        ),
        (
            Method::POST,
            format!("/runs/{run}/unarchive"),
            None,
            StatusCode::OK,
        ),
        (
            Method::GET,
            format!("/runs/{run}/settings"),
            None,
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/runs/archive".into(),
            Some(run_ids.clone()),
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/runs/unarchive".into(),
            Some(run_ids.clone()),
            StatusCode::OK,
        ),
        (
            Method::DELETE,
            format!("/runs/{run}"),
            None,
            StatusCode::NO_CONTENT,
        ),
        (
            Method::POST,
            "/runs/delete".into(),
            Some(run_ids),
            StatusCode::OK,
        ),
    ]
}

fn prepared() -> Arc<FakeStore> {
    let store = seeded();
    store
        .settings
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(id(A), json!({"model": "x"}));
    store
}

#[tokio::test]
async fn a_member_can_use_every_operation() {
    let app = app(prepared());
    for (method, uri, body, expected) in operations(A) {
        let (status, response) = call(&app, method.clone(), &uri, body).await;
        assert_eq!(status, expected, "{method} {uri}: {response}");
    }
}

#[tokio::test]
async fn anonymous_callers_get_401_before_header_path_or_body_is_judged() {
    let store = prepared();
    let app = app_as(store.clone(), Who::Anonymous);
    for (method, uri, body, _) in operations(A) {
        let (status, _) = call_with(&app, method.clone(), &uri, body, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    let (status, _) = call(&app, Method::GET, "/runs/not-a-ulid", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, Method::GET, "/runs/%FF", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn an_outsider_naming_a_real_project_sees_no_project_on_any_operation() {
    let store = prepared();
    let app = app_as(store.clone(), Who::Outsider);
    for (method, uri, body, _) in operations(A) {
        let (status, response) = call(&app, method.clone(), &uri, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(response["errors"][0]["detail"], json!("Project not found."));
        assert_eq!(response["errors"][0]["code"], json!("project_not_found"));
    }
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn every_operation_requires_a_known_project() {
    let store = prepared();
    let app = app(store.clone());
    for (method, uri, body, _) in operations(A) {
        for blank in [None, Some(""), Some("  ")] {
            let (status, response) =
                call_with(&app, method.clone(), &uri, body.clone(), blank).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}");
            assert_eq!(
                response["errors"][0],
                json!({
                    "status": "400",
                    "title": "Bad Request",
                    "detail": "Select a project with X-Scarlett-Project.",
                    "code": "project_required",
                })
            );
        }
        let (status, response) = call_with(&app, method.clone(), &uri, body, Some(GHOST)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(response["errors"][0]["code"], json!("project_not_found"));
    }
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn two_project_headers_are_refused() {
    let store = prepared();
    let request = Request::builder()
        .uri("/api/v1/runs")
        .header("x-scarlett-project", PROJECT_A)
        .header("x-scarlett-project", GHOST)
        .body(Body::empty())
        .unwrap_or_else(|error| panic!("request: {error}"));
    let (status, response) = send(&app(store), request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["errors"][0]["code"], json!("project_required"));
}

fn worker_may(method: &Method, uri: &str, own_run: bool, run_tools: bool) -> bool {
    let user_only = *method == Method::PATCH
        || uri.ends_with("/settings")
        || uri == "/runs/archive"
        || uri == "/runs/unarchive"
        || uri == "/runs/delete"
        || (*method == Method::DELETE && !uri.ends_with("/parent"));
    let project_wide = uri == "/runs" || uri.starts_with("/runs/resolve");
    !user_only && (run_tools || (own_run && !project_wide))
}

#[tokio::test]
async fn workers_get_exactly_their_capabilities() {
    for (own_run, run_tools) in [(true, false), (false, false), (true, true), (false, true)] {
        for (method, uri, body, expected) in operations(A) {
            let run = id(if own_run { A } else { B });
            let app = app_as(prepared(), Who::Worker { run, run_tools });
            let (status, response) = call(&app, method.clone(), &uri, body).await;
            let expected = if worker_may(&method, &uri, own_run, run_tools) {
                expected
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(
                status, expected,
                "{method} {uri} own={own_run} tools={run_tools}: {response}"
            );
        }
    }
}

#[tokio::test]
async fn refused_callers_learn_nothing_about_header_or_body() {
    let store = prepared();
    let app = app_as(store.clone(), Who::Nobody);
    for uri in ["/runs/archive", "/runs/unarchive", "/runs/delete"] {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1{uri}"))
            .body(Body::from("{"))
            .unwrap_or_else(|error| panic!("request: {error}"));
        let (status, _) = send(&app, request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    let (status, _) = call_with(&app, Method::GET, "/runs?sort=nope", None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn the_project_is_judged_before_the_body() {
    let store = prepared();
    let app = app(store.clone());
    let (status, _) = call_with(
        &app,
        Method::POST,
        "/runs/delete",
        Some(json!({"run_ids": []})),
        Some(GHOST),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    store.fail_with(StoreError::Database);
    let (status, body) = call(&app, Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["errors"][0]["detail"], json!("run store failed"));
}
