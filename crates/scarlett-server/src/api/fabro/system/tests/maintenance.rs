use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::*;

#[tokio::test]
async fn prune_route_dry_run_deletes_nothing_and_real_run_omits_rows() {
    let records = vec![record(
        "finished",
        "project-a",
        RunStatus::Succeeded,
        30,
        100,
    )];
    let (app, runs) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, preview) = json_response(
        app.clone(),
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"before":"9999"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        preview,
        json!({"dry_run":true,"runs":[{"run_id":"finished","dir_name":"finished","workflow_name":"Simple","size_bytes":100}],"total_count":1,"total_size_bytes":100,"deleted_count":0,"freed_bytes":0})
    );
    assert_eq!(runs.list(&scope("project-a")).await.unwrap().len(), 1);
    let (status, _, deleted) = json_response(
        app,
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"dry_run":false,"before":"9999"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        deleted,
        json!({"dry_run":false,"total_count":1,"total_size_bytes":100,"deleted_count":1,"freed_bytes":100})
    );
    assert!(deleted.get("runs").is_none());
    assert!(runs.list(&scope("project-a")).await.unwrap().is_empty());
}

#[tokio::test]
async fn prune_route_combines_workflow_labels_before_and_orphan_filters() {
    let mut matching = record("matching", "project-a", RunStatus::Succeeded, 30, 10);
    matching.record.workflow_name = "Simple Deploy".to_owned();
    matching
        .record
        .labels
        .insert("env".to_owned(), "prod".to_owned());
    let mut wrong_label = matching.clone();
    wrong_label.record.id = "wrong-label".to_owned();
    wrong_label
        .record
        .labels
        .insert("env".to_owned(), "dev".to_owned());
    let mut wrong_workflow = matching.clone();
    wrong_workflow.record.id = "wrong-workflow".to_owned();
    wrong_workflow.record.workflow_name = "Other".to_owned();
    let mut orphan = matching.clone();
    orphan.record.id = "orphan".to_owned();
    orphan.record.orphan = true;
    let (app, _) = app(
        vec![matching, wrong_label, wrong_workflow, orphan],
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    let body = json!({"before":"9999","workflow":"Simple","labels":{"env":"prod"}});
    let (status, _, preview) = json_response(
        app.clone(),
        request("POST", "/api/v1/system/prune/runs", Some(body.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["total_count"], 1);
    assert_eq!(preview["runs"][0]["run_id"], "matching");
    let mut with_orphans = body.as_object().unwrap().clone();
    with_orphans.insert("orphans".to_owned(), Value::Bool(true));
    let (_, _, preview) = json_response(
        app,
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(Value::Object(with_orphans)),
        ),
    )
    .await;
    assert_eq!(preview["total_count"], 2);
}

#[tokio::test]
async fn prune_route_keeps_active_protected_and_foreign_runs() {
    let mut protected = record("protected", "project-a", RunStatus::Succeeded, 30, 10);
    protected.record.has_children = true;
    let halted = record("halted", "project-a", RunStatus::Halted, 30, 10);
    let mut parent_running = record("parent-running", "project-a", RunStatus::Succeeded, 30, 10);
    parent_running.record.parent_running_or_halted = true;
    let mut held_scope = record("held-scope", "project-a", RunStatus::Succeeded, 30, 10);
    held_scope.record.has_held_scope = true;
    let mut deletable = record("deletable", "project-a", RunStatus::Succeeded, 30, 5);
    deletable.record.ended_at = Some(hours_ago(30));
    let records = vec![
        record("active", "project-a", RunStatus::Running, 0, 20),
        protected,
        halted,
        parent_running,
        held_scope,
        deletable,
        record("foreign", "project-b", RunStatus::Succeeded, 30, 30),
    ];
    let (app, runs) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, preview) = json_response(
        app.clone(),
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"before":"9999"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["total_count"], 1);
    assert_eq!(preview["runs"][0]["run_id"], "deletable");
    let (status, _, body) = json_response(
        app,
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"dry_run":false,"before":"9999"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["deleted_count"], 1);
    let remaining = runs.list(&scope("project-a")).await.unwrap();
    assert_eq!(remaining.len(), 5);
    assert!(!remaining.iter().any(|record| record.id == "deletable"));
    assert_eq!(runs.list(&scope("project-b")).await.unwrap().len(), 1);
}

#[tokio::test]
async fn prune_route_blocks_terminal_child_whose_succeeded_parent_holds_scope() {
    let mut parent = record("parent", "project-a", RunStatus::Succeeded, 30, 10);
    parent.record.has_held_scope = true;
    let mut child = record("child", "project-a", RunStatus::Succeeded, 30, 10);
    child.parent_id = Some("parent".to_owned());
    let (app, runs) = app(
        vec![parent, child],
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    let (status, _, preview) = json_response(
        app.clone(),
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"before":"9999"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["total_count"], 0);
    assert_eq!(preview["runs"], json!([]));
    let (status, _, body) = json_response(
        app,
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"dry_run":false,"before":"9999"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["deleted_count"], 0);
    let remaining = runs.list(&scope("project-a")).await.unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().any(|record| record.id == "child"));
    let results = runs
        .prune(&scope("project-a"), &["child".to_owned()])
        .await
        .unwrap();
    assert_eq!(
        results.first().map(|result| result.outcome),
        Some(Deletion::Protected)
    );
}

#[tokio::test]
async fn prune_route_validates_duration_and_default_staleness() {
    let records = vec![
        record("recent", "project-a", RunStatus::Succeeded, 1, 10),
        record("old", "project-a", RunStatus::Succeeded, 25, 20),
    ];
    let (validation_app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(
        validation_app.clone(),
        request("POST", "/api/v1/system/prune/runs", Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["dry_run"], true);
    assert_eq!(body["total_count"], 1);
    assert_eq!(body["runs"][0]["run_id"], "old");
    let (status, _, body) = json_response(
        validation_app.clone(),
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"older_than":"7x"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["errors"][0]["detail"],
        "invalid duration unit 'x' in '7x' (expected 'h' or 'd')"
    );
    for (raw, expected) in [
        ("", "empty duration string"),
        (
            "24",
            "invalid duration unit '4' in '24' (expected 'h' or 'd')",
        ),
        ("-1d", "invalid digit found in string"),
        ("h", "cannot parse integer from empty string"),
    ] {
        let (status, _, body) = json_response(
            validation_app.clone(),
            request(
                "POST",
                "/api/v1/system/prune/runs",
                Some(json!({"older_than":raw})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errors"][0]["detail"], expected);
    }
    let week_old = record("week-old", "project-a", RunStatus::Succeeded, 24 * 8, 30);
    let (filtered_app, _) = app(
        vec![
            record("recent", "project-a", RunStatus::Succeeded, 1, 10),
            week_old,
        ],
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    let (status, _, body) = json_response(
        filtered_app.clone(),
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"older_than":" 7d "})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total_count"], 1);
    assert_eq!(body["runs"][0]["run_id"], "week-old");
    let (status, _, body) = json_response(
        filtered_app.clone(),
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"older_than":"7é"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("invalid duration unit")
    );
    let (status, _, body) = json_response(
        filtered_app,
        request(
            "POST",
            "/api/v1/system/prune/runs",
            Some(json!({"older_than":"100000000000d"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], "duration is too large");
}
