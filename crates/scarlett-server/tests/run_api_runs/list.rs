use std::sync::Arc;

use axum::http::{Method, StatusCode};
use serde_json::json;

use crate::runs::port::{BoardColumn, Direction, Sort};
use crate::support::{FakeStore, app, call, many_runs, seeded};

#[tokio::test]
async fn page_limit_is_capped_at_100_rows() {
    let store = Arc::new(FakeStore::new());
    many_runs(&store, 130);
    let app = app(store.clone());
    let (_, body) = call(&app, Method::GET, "/runs?page[limit]=1000", None).await;
    assert_eq!(body["data"].as_array().map(Vec::len), Some(100));
    assert_eq!(body["meta"], json!({"has_more": true, "total": 130}));
    let (_, body) = call(&app, Method::GET, "/runs", None).await;
    assert_eq!(body["data"].as_array().map(Vec::len), Some(20));
}

#[tokio::test]
async fn page_offset_is_capped_at_one_million() {
    let store = seeded();
    let app = app(store.clone());
    for (asked, used) in [(999_999_u32, 999_999_u32), (u32::MAX, 1_000_000)] {
        let (status, body) = call(
            &app,
            Method::GET,
            &format!("/runs?page[offset]={asked}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(store.last_query().offset, used);
        assert_eq!(body["meta"], json!({"has_more": false, "total": 3}));
    }
}

#[tokio::test]
async fn sort_direction_and_status_reach_the_store() {
    let store = seeded();
    let app = app(store.clone());
    for (name, sort) in [
        ("created_at", Sort::CreatedAt),
        ("updated_at", Sort::UpdatedAt),
        ("status", Sort::Status),
        ("elapsed", Sort::Elapsed),
        ("repo", Sort::Repo),
        ("title", Sort::Title),
        ("workflow", Sort::Workflow),
        ("changes", Sort::Changes),
        ("size", Sort::Size),
    ] {
        for (text, direction) in [("asc", Direction::Asc), ("desc", Direction::Desc)] {
            let uri = format!("/runs?sort={name}&direction={text}&status=failed&status=archived");
            let (status, _) = call(&app, Method::GET, &uri, None).await;
            assert_eq!(status, StatusCode::OK);
            let query = store.last_query();
            assert_eq!((query.sort, query.direction), (sort, direction));
            assert_eq!(
                query.columns,
                vec![BoardColumn::Failed, BoardColumn::Archived]
            );
        }
    }
}

#[tokio::test]
async fn bad_list_parameters_are_refused() {
    let store = seeded();
    let app = app(store.clone());
    for (query, detail) in [
        ("sort=nope", "invalid sort"),
        ("direction=up", "invalid direction"),
        ("status=nope", "invalid status"),
        ("parent_id=nope", "invalid parent_id"),
        ("include_archived=1", "invalid include_archived"),
        ("page[limit]=-1", "invalid page[limit]"),
        ("page[offset]=x", "invalid page[offset]"),
    ] {
        let (status, body) = call(&app, Method::GET, &format!("/runs?{query}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["errors"][0]["detail"], json!(detail));
    }
    assert_eq!(store.calls(), 0);
}
