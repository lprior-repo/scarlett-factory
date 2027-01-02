use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::runs::port::StoreError;
use crate::support::{A, ABSENT, B, app, at, call, id, seeded};

#[tokio::test]
async fn delete_conflicts_keep_their_own_reasons() {
    for (error, detail, code) in [
        (
            StoreError::Releasing,
            "run sandbox is still being released",
            Value::Null,
        ),
        (
            StoreError::Budget,
            "run budget could not be settled; retry the request",
            json!("run_budget_unsettled"),
        ),
        (
            StoreError::Contended,
            "run is being changed by another request; retry the request",
            json!("run_contended"),
        ),
    ] {
        let store = seeded();
        store.fail_with(error);
        let uri = format!("/runs/{A}?force=true");
        let (status, body) = call(&app(store), Method::DELETE, &uri, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["errors"][0]["detail"], json!(detail));
        assert_eq!(body["errors"][0]["code"], code);
    }
}

#[tokio::test]
async fn deleting_a_running_run_names_its_status() {
    let (status, body) = call(&app(seeded()), Method::DELETE, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        json!(
            "cannot remove active run 01J000000000 (status: running, use force=true or --force to force)"
        )
    );
}

#[tokio::test]
async fn invalid_parent_ids_are_explained() {
    for (parent, reason) in [
        ("nope", "invalid length"),
        ("01J0000000000000000000000U", "invalid character"),
    ] {
        let (status, body) = call(
            &app(seeded()),
            Method::PUT,
            &format!("/runs/{A}/parent"),
            Some(json!({"parent_id": parent})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["errors"][0]["detail"],
            json!(format!("invalid parent run ID: {reason}"))
        );
    }
}

#[tokio::test]
async fn unarchiving_an_absent_run_is_not_found() {
    let uri = format!("/runs/{ABSENT}/unarchive");
    let (status, body) = call(&app(seeded()), Method::POST, &uri, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Run not found."));
}

#[tokio::test]
async fn settings_tell_missing_run_missing_settings_and_empty_settings_apart() {
    let store = seeded();
    store
        .settings
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(id(B), json!({}));
    let app = app(store);
    for (run, status, detail) in [
        (ABSENT, StatusCode::NOT_FOUND, "Run not found."),
        (A, StatusCode::NOT_FOUND, "Run settings not found."),
    ] {
        let (actual, body) = call(&app, Method::GET, &format!("/runs/{run}/settings"), None).await;
        assert_eq!(actual, status);
        assert_eq!(body["errors"][0]["detail"], json!(detail));
    }
    let (status, body) = call(&app, Method::GET, &format!("/runs/{B}/settings"), None).await;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
}

#[tokio::test]
async fn timing_follows_the_clock_until_the_run_ends() {
    let store = seeded();
    let app = app(store.clone());
    let uri = format!("/runs/{A}");
    let (_, body) = call(&app, Method::GET, &uri, None).await;
    assert_eq!(body["timing"], Value::Null);
    let mut run = store.record(id(A)).unwrap_or_else(|| panic!("seeded"));
    run.started_at = Some(at(400));
    store.put_sync(run.clone());
    let (_, body) = call(&app, Method::GET, &uri, None).await;
    assert_eq!(
        body["timing"],
        json!({"wall_time_ms": 600_000, "inference_time_ms": 0, "tool_time_ms": 0, "active_time_ms": 0})
    );
    run.completed_at = Some(at(450));
    store.put_sync(run);
    let (_, body) = call(&app, Method::GET, &uri, None).await;
    assert_eq!(body["timing"]["wall_time_ms"], json!(50_000));
    assert_eq!(
        body["timestamps"]["completed_at"],
        json!("1970-01-01T00:07:30Z")
    );
}

#[tokio::test]
async fn repository_is_named_from_its_origin() {
    let store = seeded();
    let app = app(store.clone());
    for (origin, name, provider) in [
        ("https://github.com/acme/app.git", "acme/app", "github"),
        ("git@github.com:acme/app.git", "acme/app", "github"),
        ("ssh://git@gitlab.example/team/sub/app", "sub/app", "git"),
        ("https://git.example/app", "app", "git"),
        ("https://git.example/", "unknown", "git"),
    ] {
        let mut run = store.record(id(A)).unwrap_or_else(|| panic!("seeded"));
        run.repository_origin_url = Some(origin.to_string());
        store.put_sync(run);
        let (_, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
        assert_eq!(
            body["repository"],
            json!({"name": name, "origin_url": origin, "provider": provider})
        );
    }
}
