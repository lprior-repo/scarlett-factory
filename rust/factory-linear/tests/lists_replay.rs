//! Replays captured project, team and comment list scenarios from
//! `tests/fixtures/linear-replay.json` through the real `Client` operations.
//! Inputs mirror the capture script exactly; each request is checked against
//! the recording (URL, bearer header, query, variables).

mod common;

use common::*;
use factory_linear::error::LinearError;
use factory_linear::graphql::Client;
use serde_json::{Value, json};

fn list_replay(name: &str, op: impl FnOnce(&Client<'_>) -> Result<Vec<Value>, LinearError>) {
    replay(name, |client| op(client).map(Value::Array));
}

fn comment(id: &str) -> Value {
    json!({
        "id": id,
        "body": format!("comment {id}"),
        "url": format!("https://linear.app/x/i/{id}"),
        "issue": { "id": "i1", "identifier": "ENG-1" },
        "user": null,
        "parent": null,
        "createdAt": "2026-01-01T00:00:00.000Z",
        "updatedAt": "2026-01-01T00:00:00.000Z",
    })
}

fn first_comment_page(has_next: bool, end: Option<&str>) -> Value {
    json!({ "nodes": [comment("c1")], "pageInfo": { "hasNextPage": has_next, "endCursor": end } })
}

#[test]
fn list_projects_first_page_replays() {
    replay("list_projects_first_page", |c| c.list_projects(2, None));
}

#[test]
fn list_projects_with_after_replays() {
    replay("list_projects_with_after", |c| {
        c.list_projects(2, Some("pc1"))
    });
}

#[test]
fn list_projects_http_500_replays() {
    replay("list_projects_http_500", |c| c.list_projects(2, None));
}

#[test]
fn list_all_projects_follows_pages_replays() {
    list_replay("list_all_projects_two_pages", |c| c.list_all_projects(5, 2));
}

#[test]
fn list_all_projects_stops_at_max_pages_replays() {
    list_replay("list_all_projects_max_pages_stops", |c| {
        c.list_all_projects(1, 2)
    });
}

#[test]
fn list_all_projects_repeated_cursor_is_invalid_replays() {
    list_replay("list_all_projects_repeated_cursor", |c| {
        c.list_all_projects(5, 2)
    });
}

#[test]
fn list_all_projects_missing_end_cursor_is_invalid_replays() {
    list_replay("list_all_projects_missing_end_cursor", |c| {
        c.list_all_projects(5, 2)
    });
}

#[test]
fn list_teams_first_page_replays() {
    replay("list_teams_first_page", |c| c.list_teams(2, None));
}

#[test]
fn list_teams_with_after_replays() {
    replay("list_teams_with_after", |c| c.list_teams(2, Some("tc1")));
}

#[test]
fn list_all_teams_follows_pages_replays() {
    list_replay("list_all_teams_two_pages", |c| c.list_all_teams(5, 2));
}

#[test]
fn list_all_teams_repeated_cursor_is_invalid_replays() {
    list_replay("list_all_teams_repeated_cursor", |c| c.list_all_teams(5, 2));
}

#[test]
fn collect_issue_comments_follows_pages_replays() {
    list_replay("collect_issue_comments_follows_pages", |c| {
        c.collect_issue_comments("ENG-1", &first_comment_page(true, Some("cc1")), 5, 2)
    });
}

#[test]
fn collect_issue_comments_stops_at_max_pages_replays() {
    list_replay("collect_issue_comments_max_pages_stops", |c| {
        c.collect_issue_comments("ENG-1", &first_comment_page(true, Some("cc1")), 2, 2)
    });
}

#[test]
fn collect_issue_comments_issue_gone_stops_replays() {
    list_replay("collect_issue_comments_issue_gone_stops", |c| {
        c.collect_issue_comments("ENG-1", &first_comment_page(true, Some("cc1")), 5, 2)
    });
}

#[test]
fn collect_issue_comments_repeated_cursor_is_invalid_replays() {
    list_replay("collect_issue_comments_repeated_cursor", |c| {
        c.collect_issue_comments("ENG-1", &first_comment_page(true, Some("cc1")), 5, 2)
    });
}

#[test]
fn collect_issue_comments_missing_first_cursor_is_invalid_replays() {
    list_replay("collect_issue_comments_missing_first_cursor", |c| {
        c.collect_issue_comments("ENG-1", &first_comment_page(true, None), 5, 2)
    });
}

#[test]
fn collect_issue_comments_single_page_replays() {
    list_replay("collect_issue_comments_single_page", |c| {
        c.collect_issue_comments("ENG-1", &first_comment_page(false, None), 5, 2)
    });
}
