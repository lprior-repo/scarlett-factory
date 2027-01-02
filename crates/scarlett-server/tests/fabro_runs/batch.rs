use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};

use crate::runs::RunId;
use crate::runs::port::StoreError;
use crate::support::{A, ABSENT, B, C, FakeStore, PROJECT_A, app, call, many_runs, seeded, send};

const URIS: [&str; 3] = ["/runs/archive", "/runs/unarchive", "/runs/delete"];

fn fresh_ids(count: u128) -> Vec<String> {
    (1..=count)
        .map(|value| RunId::from_u128(value).to_string())
        .collect()
}

async fn raw(uri: &str, content_type: Option<&str>, body: &'static str) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(if uri.starts_with("/api/v1") {
            uri.to_owned()
        } else {
            format!("/api/v1{uri}")
        })
        .header("x-scarlett-project", PROJECT_A);
    if let Some(content_type) = content_type {
        request = request.header("content-type", content_type);
    }
    let request = request
        .body(Body::from(body))
        .unwrap_or_else(|error| panic!("request: {error}"));
    send(&app(seeded()), request).await
}

#[tokio::test]
async fn unknown_fields_malformed_json_and_content_type_are_refused() {
    let store = seeded();
    for uri in URIS {
        let body = json!({"run_ids": [A], "forec": true});
        let (status, _) = call(&app(store.clone()), Method::POST, uri, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        let (status, _) = raw(uri, Some("application/json"), "{").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        let (status, _) = raw(uri, Some("text/plain"), r#"{"run_ids":[]}"#).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{uri}");
        let (status, _) = raw(uri, None, r#"{"run_ids":[]}"#).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{uri}");
    }
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn limits_and_duplicates_hold_for_every_batch_operation() {
    let store = seeded();
    let app = app(store.clone());
    for uri in URIS {
        for (run_ids, detail) in [
            (
                fresh_ids(251),
                "run_ids must contain no more than 250 run IDs.",
            ),
            (
                vec![A.into(), A.to_lowercase()],
                "run_ids must not contain duplicate IDs.",
            ),
            (Vec::new(), "run_ids must contain at least one run ID."),
        ] {
            let body = json!({"run_ids": run_ids});
            let (status, response) = call(&app, Method::POST, uri, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(response["errors"][0]["detail"], json!(detail), "{uri}");
        }
    }
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn delete_accepts_exactly_250_and_keeps_request_order() {
    let store = Arc::new(FakeStore::new());
    let mut ids = many_runs(&store, 250);
    ids.reverse();
    let body = json!({"run_ids": ids});
    let (status, response) = call(&app(store), Method::POST, "/runs/delete", Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        response["summary"],
        json!({"requested": 250, "succeeded": 250, "failed": 0})
    );
    let order: Vec<&str> = response["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["run_id"].as_str())
        .collect();
    assert_eq!(order, ids);
}

#[tokio::test]
async fn items_return_the_canonical_run_id() {
    for (uri, run) in [
        ("/runs/archive", A),
        ("/runs/unarchive", C),
        ("/runs/delete", A),
    ] {
        let body = json!({"run_ids": [run.to_lowercase(), B.to_lowercase()]});
        let (_, response) = call(&app(seeded()), Method::POST, uri, Some(body)).await;
        assert_eq!(response["results"][0]["run_id"], json!(run), "{uri}");
        assert_eq!(response["results"][0]["ok"], json!(true), "{uri}");
        assert_eq!(response["results"][1]["run_id"], json!(B), "{uri}");
        assert_eq!(response["results"][1]["ok"], json!(false), "{uri}");
    }
}

#[tokio::test]
async fn delete_maps_not_found_to_error_while_lifecycle_uses_not_found() {
    for uri in ["/runs/archive", "/runs/unarchive"] {
        let (_, response) = call(
            &app(seeded()),
            Method::POST,
            uri,
            Some(json!({"run_ids": [ABSENT]})),
        )
        .await;
        assert_eq!(response["results"][0]["ok"], json!(false), "{uri}");
        assert_eq!(response["results"][0]["outcome"], json!("not_found"), "{uri}");
    }
    let store = seeded();
    store.fail_with(StoreError::NotFound);
    let (_, response) = call(
        &app(store),
        Method::POST,
        "/runs/delete",
        Some(json!({"run_ids": [A]})),
    )
    .await;
    assert_eq!(response["results"][0]["ok"], json!(false));
    assert_eq!(response["results"][0]["outcome"], json!("error"));
}

#[tokio::test]
async fn a_store_failure_is_an_error_item_and_never_a_success() {
    let store = seeded();
    store.fail_with(StoreError::Database);
    let app = app(store);
    for uri in URIS {
        let body = json!({"run_ids": [A]});
        let (status, response) = call(&app, Method::POST, uri, Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            response["summary"],
            json!({"requested": 1, "succeeded": 0, "failed": 1})
        );
        assert_eq!(
            response["results"][0],
            json!({
                "run_id": A,
                "ok": false,
                "outcome": "error",
                "error": {
                    "status": "500",
                    "title": "Internal Server Error",
                    "detail": "run store failed",
                    "meta": {},
                },
            })
        );
    }
}

#[tokio::test]
async fn a_releasing_sandbox_is_a_conflict_item() {
    let store = seeded();
    store.fail_with(StoreError::Releasing);
    let body = json!({"run_ids": [A], "force": true});
    let (_, response) = call(&app(store), Method::POST, "/runs/delete", Some(body)).await;
    assert_eq!(response["results"][0]["ok"], json!(false));
    assert_eq!(response["results"][0]["outcome"], json!("conflict"));
    assert_eq!(
        response["results"][0]["error"]["detail"],
        json!("run sandbox is still being released")
    );
}
