#![forbid(unsafe_code)]

#[path = "../src/api/run_api/runs.rs"]
mod runs;

#[path = "run_api_runs/access.rs"]
mod access;
#[path = "run_api_runs/batch.rs"]
mod batch;
#[path = "run_api_runs/errors.rs"]
mod errors;
#[path = "run_api_runs/list.rs"]
mod list;
#[path = "run_api_runs/support.rs"]
mod support;

use std::str::FromStr;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use runs::{FailureReason, RunId, RunRecord, RunStatus};
use serde_json::{Value, json};
use support::{
    A, ABSENT, B, C, FakeStore, GHOST, PROJECT_A, PROJECT_B, Who, app, app_as, at, call, call_with,
    data_strings, id, many_runs, seeded,
};

#[tokio::test]
async fn ulid_codec_roundtrip_and_rejections() {
    let parsed = id("01ARZ3NDEKTSV4RRFFQ69G5FAV");
    assert_eq!(parsed.to_string(), "01ARZ3NDEKTSV4RRFFQ69G5FAV");
    assert_eq!(id(&parsed.to_string()), parsed);
    assert!(RunId::from_str("not-a-ulid").is_err());
    assert!(RunId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FA").is_err());
    assert!(RunId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FAVX").is_err());
    assert!(RunId::from_str("ZZARZ3NDEKTSV4RRFFQ69G5FAV").is_err());
    assert_eq!(id("01j0000000000000000000000a").to_string(), A);
}

#[tokio::test]
async fn list_defaults_to_created_desc_with_total() {
    let store = seeded();
    let (status, body) = call(&app(store), Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    let ids = data_strings(&body, "id");
    assert_eq!(ids, vec![C.to_string(), B.to_string(), A.to_string()]);
    assert_eq!(body["meta"], json!({"has_more": false, "total": 3}));
}

#[tokio::test]
async fn list_paginates_and_clamps() {
    let store = seeded();
    let app = app(store);
    let (status, body) = call(
        &app,
        Method::GET,
        "/runs?page[limit]=2&page[offset]=0",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 2);
    assert_eq!(body["meta"], json!({"has_more": true, "total": 3}));
    let (_, body) = call(
        &app,
        Method::GET,
        "/runs?page[limit]=2&page[offset]=2",
        None,
    )
    .await;
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 1);
    assert_eq!(body["meta"]["has_more"], json!(false));
    let (_, body) = call(&app, Method::GET, "/runs?page[offset]=5", None).await;
    assert_eq!(body["data"], json!([]));
    assert_eq!(body["meta"], json!({"has_more": false, "total": 3}));
    let (_, body) = call(&app, Method::GET, "/runs?page[limit]=0", None).await;
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 1);
    let (_, body) = call(&app, Method::GET, "/runs?page[limit]=1000", None).await;
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 3);
}

#[tokio::test]
async fn list_archive_visibility_and_status_filter() {
    let store = seeded();
    store.put_sync({
        let mut run = store.record(id(A)).unwrap_or_else(|| panic!("seeded"));
        run.archived_at = Some(at(50));
        run
    });
    let app = app(store);
    let (_, body) = call(&app, Method::GET, "/runs", None).await;
    assert_eq!(body["meta"]["total"], json!(2));
    let (_, body) = call(&app, Method::GET, "/runs?include_archived=true", None).await;
    assert_eq!(body["meta"]["total"], json!(3));
    let (_, body) = call(&app, Method::GET, "/runs?status=archived", None).await;
    assert_eq!(body["meta"]["total"], json!(1));
    assert_eq!(body["data"][0]["id"], json!(A));
    let (_, body) = call(&app, Method::GET, "/runs?status=succeeded", None).await;
    assert_eq!(body["meta"]["total"], json!(0));
}

#[tokio::test]
async fn list_parent_filter_and_children_count() {
    let store = seeded();
    let mut child = RunRecord::new(
        id("01J0000000000000000000000D"),
        "x",
        RunStatus::Succeeded,
        at(4),
    );
    child.parent_id = Some(id(A));
    store.seed(child);
    let app = app(store);
    let (_, body) = call(&app, Method::GET, &format!("/runs?parent_id={A}"), None).await;
    assert_eq!(body["meta"]["total"], json!(1));
    let (_, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(body["children_count"], json!(1));
    let (_, body) = call(
        &app,
        Method::GET,
        "/runs?parent_id=01ARZ3NDEKTSV4RRFFQ69G5FAV",
        None,
    )
    .await;
    assert_eq!(body["meta"], json!({"has_more": false, "total": 0}));
}

#[tokio::test]
async fn list_sorts_by_title_case_insensitive() {
    let store = seeded();
    let app = app(store);
    let (_, body) = call(&app, Method::GET, "/runs?sort=title&direction=asc", None).await;
    let titles = data_strings(&body, "title");
    assert_eq!(
        titles,
        vec!["A".to_string(), "b".to_string(), "c".to_string()]
    );
}

#[tokio::test]
async fn resolve_by_prefix_and_workflow() {
    let store = seeded();
    let app = app(store);
    let (status, body) = call(
        &app,
        Method::GET,
        &format!("/runs/resolve?selector={A}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(A));
    let (status, body) = call(
        &app,
        Method::GET,
        "/runs/resolve?selector=01J00000000000000000000",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("Ambiguous prefix")
    );
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=%20%20", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("Run selector must not be empty.")
    );
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=zzz", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("No run found matching 'zzz' (tried run ID prefix and workflow name)")
    );
    let (status, _) = call(
        &app,
        Method::GET,
        "/runs/resolve?selector=01j0000000000000000000000a",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=my-flow", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(B));
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=MY-FLOW", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(B));
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=myflow", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(B));
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=y-flo", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(B));
}

#[tokio::test]
async fn retrieve_validates_id_and_presence() {
    let store = seeded();
    let app = app(store);
    let (status, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(A));
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    assert!(body.get("parent_id").is_none());
    assert_eq!(body["children_count"], json!(0));
    let (status, body) = call(&app, Method::GET, "/runs/not-a-ulid", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("Invalid run ID."));
    assert_eq!(body["errors"][0]["status"], json!("400"));
    assert_eq!(body["errors"][0]["title"], json!("Bad Request"));
    let (status, body) = call(&app, Method::GET, &format!("/runs/{ABSENT}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Run not found."));
}

#[tokio::test]
async fn update_title_rules_and_idempotence() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(
        &app,
        Method::PATCH,
        &format!("/runs/{A}"),
        Some(json!({"title": "  New name  "})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["title"], json!("New name"));
    let (status, _) = call(
        &app,
        Method::PATCH,
        &format!("/runs/{A}"),
        Some(json!({"title": "New name"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(store.title_writes(id(A)), 1);
    for (title, detail) in [
        ("   ", "run title must not be blank"),
        ("a\nb", "run title must be a single line"),
        ("Bad\rTitle", "run title must be a single line"),
    ] {
        let (status, body) = call(
            &app,
            Method::PATCH,
            &format!("/runs/{A}"),
            Some(json!({"title": title})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errors"][0]["detail"], json!(detail));
    }
    let long: String = std::iter::repeat('x').take(101).collect();
    let (status, body) = call(
        &app,
        Method::PATCH,
        &format!("/runs/{A}"),
        Some(json!({"title": long})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("run title must be at most 100 characters")
    );
    let hundred: String = std::iter::repeat('x').take(100).collect();
    let (status, _) = call(
        &app,
        Method::PATCH,
        &format!("/runs/{A}"),
        Some(json!({"title": hundred})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        Method::PATCH,
        &format!("/runs/{ABSENT}"),
        Some(json!({"title": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_terminal_active_and_absent() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(&app, Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["meta"]["total"], json!(3));
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&app, Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["data"].is_array());
    assert_eq!(body["meta"], json!({"has_more": false, "total": 2}));
    assert_eq!(
        data_strings(&body, "id"),
        vec![C.to_string(), B.to_string()]
    );
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = call(&app, Method::DELETE, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("cannot remove active run")
    );
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{B}?force=true"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{ABSENT}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn link_parent_validation_and_cycles() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(
        &app,
        Method::PUT,
        &format!("/runs/{B}/parent"),
        Some(json!({"parent_id": A})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["parent_id"], json!(A));
    let (status, _) = call(
        &app,
        Method::PUT,
        &format!("/runs/{B}/parent"),
        Some(json!({"parent_id": A})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &app,
        Method::PUT,
        &format!("/runs/{A}/parent"),
        Some(json!({"parent_id": A})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("A run cannot be its own parent.")
    );
    let (status, body) = call(
        &app,
        Method::PUT,
        &format!("/runs/{A}/parent"),
        Some(json!({"parent_id": B})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("Parent link would create a cycle.")
    );
    let (status, body) = call(
        &app,
        Method::PUT,
        &format!("/runs/{C}/parent"),
        Some(json!({"parent_id": ABSENT})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Parent run not found."));
    let (status, _) = call(
        &app,
        Method::PUT,
        &format!("/runs/{C}/parent"),
        Some(json!({"parent_id": "nope"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        Method::PUT,
        &format!("/runs/{ABSENT}/parent"),
        Some(json!({"parent_id": A})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(body["children_count"], json!(1));
}

#[tokio::test]
async fn unlink_parent_omits_key_and_is_idempotent() {
    let store = seeded();
    store.put_sync({
        let mut run = store.record(id(B)).unwrap_or_else(|| panic!("seeded"));
        run.parent_id = Some(id(A));
        run
    });
    let app = app(store);
    let (status, body) = call(&app, Method::DELETE, &format!("/runs/{B}/parent"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("parent_id").is_none());
    let (status, body) = call(&app, Method::DELETE, &format!("/runs/{B}/parent"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("parent_id").is_none());
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/runs/{ABSENT}/parent"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn archive_and_unarchive_rules() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(&app, Method::POST, &format!("/runs/{A}/archive"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lifecycle"]["archived"], json!(true));
    assert!(body["lifecycle"]["archived_at"].is_string());
    let first = body["lifecycle"]["archived_at"].clone();
    let (status, body) = call(&app, Method::POST, &format!("/runs/{A}/archive"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lifecycle"]["archived_at"], first);
    let (status, body) = call(&app, Method::POST, &format!("/runs/{B}/archive"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        json!(format!(
            "run {B} must be terminal (succeeded, failed, or dead) to archive; current status is running"
        ))
    );
    let (status, _) = call(&app, Method::POST, &format!("/runs/{ABSENT}/archive"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&app, Method::POST, &format!("/runs/{A}/unarchive"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    assert_eq!(body["lifecycle"]["archived_at"], Value::Null);
    let (status, _) = call(&app, Method::POST, &format!("/runs/{A}/unarchive"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&app, Method::POST, &format!("/runs/{B}/unarchive"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        json!(format!(
            "run {B} is not archived (status: running); nothing to unarchive"
        ))
    );
}

#[tokio::test]
async fn batch_archive_validates_ids_and_reports_per_item() {
    let store = Arc::new(FakeStore::new());
    let ids = many_runs(&store, 3);
    let mut running = RunRecord::new(id(B), "live", RunStatus::Running, at(50));
    running.title = "live".to_string();
    store.seed(running);
    let app = app(store);

    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": []})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("run_ids must contain at least one run ID.")
    );

    let too_many: Vec<String> = (0..251)
        .map(|index| RunId::from_u128(index as u128 + 1).to_string())
        .collect();
    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": too_many})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("run_ids must contain no more than 250 run IDs.")
    );

    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": [A, A]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("run_ids must not contain duplicate IDs.")
    );

    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": ["nope"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("run_ids contains invalid run ID: nope")
    );

    let request = json!({"run_ids": [ids[0].clone(), B, ABSENT]});
    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(request)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["summary"],
        json!({"requested": 3, "succeeded": 1, "failed": 2})
    );
    let results = body["results"]
        .as_array()
        .unwrap_or_else(|| panic!("results"));
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["ok"], json!(true));
    assert_eq!(results[0]["outcome"], json!("archived"));
    assert_eq!(results[0]["run"]["lifecycle"]["archived"], json!(true));
    assert_eq!(results[1]["ok"], json!(false));
    assert_eq!(results[1]["outcome"], json!("conflict"));
    assert!(
        results[1]["error"]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("must be terminal")
    );
    assert_eq!(results[2]["outcome"], json!("not_found"));

    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": [ids[0].clone()]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["outcome"], json!("already_archived"));

    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/unarchive",
        Some(json!({"run_ids": [ids[0].clone(), ids[1].clone()]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["outcome"], json!("unarchived"));
    assert_eq!(body["results"][1]["outcome"], json!("not_archived"));
    assert_eq!(
        body["summary"],
        json!({"requested": 2, "succeeded": 2, "failed": 0})
    );
}

#[tokio::test]
async fn batch_archive_accepts_exactly_250() {
    let store = Arc::new(FakeStore::new());
    let ids = many_runs(&store, 250);
    let (status, body) = call(
        &app(store),
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": ids})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["summary"],
        json!({"requested": 250, "succeeded": 250, "failed": 0})
    );
}

#[tokio::test]
async fn batch_delete_reports_outcomes() {
    let store = Arc::new(FakeStore::new());
    let ids = many_runs(&store, 2);
    store.seed(RunRecord::new(id(B), "live", RunStatus::Running, at(50)));
    let mut parent = RunRecord::new(id(C), "parent", RunStatus::Succeeded, at(60));
    parent.title = "parent".to_string();
    store.seed(parent);
    let mut child = RunRecord::new(
        id("01J0000000000000000000000D"),
        "child",
        RunStatus::Succeeded,
        at(61),
    );
    child.parent_id = Some(id(C));
    store.seed(child);
    store.mark_engine_child(id(C));
    let app = app(store);

    let request = json!({"run_ids": [ids[0].clone(), B, ABSENT, C]});
    let (status, body) = call(&app, Method::POST, "/runs/delete", Some(request)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["summary"],
        json!({"requested": 4, "succeeded": 2, "failed": 2})
    );
    let results = body["results"]
        .as_array()
        .unwrap_or_else(|| panic!("results"));
    assert_eq!(results[0]["outcome"], json!("deleted"));
    assert_eq!(results[1]["outcome"], json!("conflict"));
    assert!(
        results[1]["error"]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("cannot remove active run")
    );
    assert_eq!(results[2]["outcome"], json!("already_absent"));
    assert_eq!(results[2]["ok"], json!(true));
    assert_eq!(results[3]["outcome"], json!("conflict"));
    assert!(
        results[3]["error"]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("engine children")
    );

    let (status, body) = call(
        &app,
        Method::POST,
        "/runs/delete",
        Some(json!({"run_ids": [B], "force": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["outcome"], json!("deleted"));
}

#[tokio::test]
async fn delete_rejects_run_with_engine_children() {
    let store = Arc::new(FakeStore::new());
    let mut parent = RunRecord::new(id(A), "parent", RunStatus::Succeeded, at(1));
    parent.title = "parent".to_string();
    store.seed(parent);
    let mut child = RunRecord::new(id(B), "child", RunStatus::Succeeded, at(2));
    child.parent_id = Some(id(A));
    store.seed(child);
    store.mark_engine_child(id(A));
    let (status, body) = call(&app(store), Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .contains("engine children")
    );
}

#[tokio::test]
async fn delete_api_parent_preserves_child_reference() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "parent", RunStatus::Succeeded, at(1)));
    let mut child = RunRecord::new(id(B), "child", RunStatus::Succeeded, at(2));
    child.parent_id = Some(id(A));
    store.seed(child);
    let app = app(store.clone());
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(&app, Method::GET, &format!("/runs/{B}"), None).await;
    assert_eq!(body["parent_id"], json!(A));
}

#[tokio::test]
async fn settings_endpoint() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "a", RunStatus::Succeeded, at(1)));
    store.seed(RunRecord::new(id(B), "b", RunStatus::Succeeded, at(2)));
    store.seed_in(
        PROJECT_B,
        RunRecord::new(id(C), "foreign", RunStatus::Succeeded, at(3)),
    );
    let settings = json!({
        "project": {},
        "workflow": {"graph": "workflow.run_api"},
        "environments": {},
        "run": {"goal": {"type": "inline", "value": "hello"}}
    });
    let foreign_settings = json!({
        "project": {},
        "workflow": {"graph": "foreign.run_api"},
        "environments": {},
        "run": {"goal": {"type": "inline", "value": "foreign"}}
    });
    {
        let mut stored = store.settings.lock().unwrap_or_else(|e| e.into_inner());
        stored.insert(id(B), settings);
        stored.insert(id(C), foreign_settings.clone());
    }
    let app = app(store);
    let (status, body) = call(&app, Method::GET, &format!("/runs/{A}/settings"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("Run settings not found.")
    );
    let (status, body) = call(&app, Method::GET, &format!("/runs/{B}/settings"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "project": {},
            "workflow": {"graph": "workflow.run_api"},
            "environments": {},
            "run": {"goal": {"type": "inline", "value": "hello"}}
        })
    );
    let object = body
        .as_object()
        .unwrap_or_else(|| panic!("settings object: {body}"));
    assert_eq!(object.len(), 4);
    for key in ["project", "workflow", "environments", "run"] {
        assert!(object.contains_key(key), "missing settings key {key}");
    }
    for key in ["_version", "cli", "features", "server"] {
        assert!(!object.contains_key(key), "unexpected settings key {key}");
    }
    assert_eq!(body["workflow"]["graph"], json!("workflow.run_api"));
    assert_eq!(
        body["run"]["goal"],
        json!({"type": "inline", "value": "hello"})
    );
    let (status, body) = call(&app, Method::GET, &format!("/runs/{ABSENT}/settings"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Run not found."));
    let (status, body) = call(&app, Method::GET, &format!("/runs/{C}/settings"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Run not found."));
    let (status, body) = call_with(
        &app,
        Method::GET,
        &format!("/runs/{C}/settings"),
        None,
        Some(PROJECT_B),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, foreign_settings);
    let (status, _) = call(&app, Method::GET, "/runs/nope/settings", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn authorizer_denies_mutations_and_reads() {
    let store = seeded();
    let app = app_as(store, Who::Nobody);
    for (method, uri) in [
        (Method::GET, format!("/runs/{A}")),
        (Method::GET, "/runs".to_string()),
        (Method::PATCH, format!("/runs/{A}")),
        (Method::DELETE, format!("/runs/{A}")),
        (Method::POST, format!("/runs/{A}/archive")),
    ] {
        let body = if method == Method::PATCH {
            Some(json!({"title": "x"}))
        } else {
            None
        };
        let (status, body) = call(&app, method, &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(body["errors"][0]["detail"], json!("Access denied."));
    }
}

#[tokio::test]
async fn foreign_project_is_invisible_and_untouched() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "local", RunStatus::Succeeded, at(1)));
    let mut foreign = RunRecord::new(id(B), "foreign", RunStatus::Succeeded, at(2));
    foreign.workflow_slug = Some("foreign-flow".to_string());
    store.seed_in(PROJECT_B, foreign);
    store
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id(B), json!({"project": "foreign"}));
    let local_app = app(store.clone());
    let (status, _) = call(&local_app, Method::GET, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &local_app,
        Method::PATCH,
        &format!("/runs/{B}"),
        Some(json!({"title": "changed"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&local_app, Method::DELETE, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &local_app,
        Method::POST,
        &format!("/runs/{B}/archive"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &local_app,
        Method::GET,
        &format!("/runs/{B}/settings"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &local_app,
        Method::PUT,
        &format!("/runs/{B}/parent"),
        Some(json!({"parent_id": A})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &local_app,
        Method::DELETE,
        &format!("/runs/{B}/parent"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&local_app, Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["meta"]["total"], json!(1));
    assert_eq!(body["data"][0]["id"], json!(A));
    let (_, body) = call(
        &local_app,
        Method::GET,
        &format!("/runs?parent_id={B}"),
        None,
    )
    .await;
    assert_eq!(body["meta"]["total"], json!(0));
    let (_, body) = call(
        &local_app,
        Method::GET,
        &format!("/runs/resolve?selector={B}"),
        None,
    )
    .await;
    assert_eq!(body["errors"][0]["status"], json!("404"));
    let (_, body) = call(
        &local_app,
        Method::POST,
        "/runs/archive",
        Some(json!({"run_ids": [B]})),
    )
    .await;
    assert_eq!(body["results"][0]["outcome"], json!("not_found"));
    let (_, body) = call(
        &local_app,
        Method::POST,
        "/runs/delete",
        Some(json!({"run_ids": [B]})),
    )
    .await;
    assert_eq!(body["results"][0]["outcome"], json!("already_absent"));
    let (_, body) = call(
        &local_app,
        Method::PUT,
        &format!("/runs/{A}/parent"),
        Some(json!({"parent_id": B})),
    )
    .await;
    assert_eq!(body["errors"][0]["status"], json!("404"));

    let foreign_app = app(store.clone());
    let (_, body) = call_with(
        &foreign_app,
        Method::GET,
        &format!("/runs/{B}"),
        None,
        Some(PROJECT_B),
    )
    .await;
    assert_eq!(body["title"], json!("foreign"));
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    let (_, body) = call_with(
        &foreign_app,
        Method::GET,
        &format!("/runs/{B}/settings"),
        None,
        Some(PROJECT_B),
    )
    .await;
    assert_eq!(body["project"], json!("foreign"));
    let (_, body) = call_with(&foreign_app, Method::GET, "/runs", None, Some(PROJECT_B)).await;
    assert_eq!(body["meta"]["total"], json!(1));
    assert_eq!(body["data"][0]["id"], json!(B));
    let (_, body) = call_with(
        &foreign_app,
        Method::GET,
        &format!("/runs/resolve?selector=foreign-flow"),
        None,
        Some(PROJECT_B),
    )
    .await;
    assert_eq!(body["id"], json!(B));
}

#[tokio::test]
async fn missing_project_header_is_rejected_and_unknown_project_is_404() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "local", RunStatus::Succeeded, at(1)));
    let app = app(store);
    let (status, body) = call_with(&app, Method::GET, "/runs", None, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("Select a project with X-Scarlett-Project.")
    );
    let (status, body) =
        call_with(&app, Method::GET, &format!("/runs/{A}"), None, Some(GHOST)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Project not found."));
    let (status, _) = call_with(&app, Method::GET, "/runs", None, Some(GHOST)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn run_json_shape_matches_run_api_contract() {
    let store = seeded();
    let (_, body) = call(&app(store), Method::GET, &format!("/runs/{A}"), None).await;
    for key in [
        "id",
        "children_count",
        "title",
        "goal",
        "workflow",
        "automation",
        "repository",
        "created_by",
        "origin",
        "labels",
        "lifecycle",
        "sandbox",
        "models",
        "source_directory",
        "timestamps",
        "timing",
        "usage",
        "size",
        "ask_run_api",
        "diff",
        "pull_request",
        "current_question",
        "superseded_by",
        "retried_from",
        "links",
    ] {
        assert!(body.get(key).is_some(), "missing key {key}");
    }
    assert_eq!(body["created_by"], Value::Null);
    assert_eq!(body["workflow"]["node_count"], Value::Null);
    assert_eq!(body["workflow"]["edge_count"], Value::Null);
    assert_eq!(body["origin"], json!({"kind": "api"}));
    assert_eq!(body["usage"], json!({"tokens": {}}));
    assert_eq!(body["size"], json!("XS"));
    assert_eq!(body["ask_run_api"]["available"], json!(false));
    assert_eq!(body["ask_run_api"]["unavailable_reason"], json!("no_sandbox"));
    assert_eq!(
        body["lifecycle"]["status"],
        json!({"kind": "succeeded", "reason": "completed"})
    );
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    assert_eq!(body["lifecycle"]["archived_at"], Value::Null);
    assert!(body["timestamps"]["created_at"].is_string());
}
