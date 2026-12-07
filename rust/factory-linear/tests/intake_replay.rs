//! Replays captured intake scenarios (`list_issues_*`, `intake_list_sources`)
//! from `tests/fixtures/linear-replay.json` through `factory_linear::intake`.

mod common;

use common::*;
use factory_linear::error::LinearError;
use factory_linear::intake::{IntakePage, list_intake_issues, list_items, list_sources};
use factory_linear::source_set::encode_list_cursor;
use serde_json::{Value, json};

fn s(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn page_json(page: &IntakePage) -> Value {
    json!({
        "issues": page.issues.iter().map(|i| i.to_json()).collect::<Vec<_>>(),
        "nextCursor": page.next_cursor,
    })
}

#[test]
fn intake_list_sources_replays() {
    replay("intake_list_sources", |c| list_sources(c).map(Value::Array));
}

#[test]
fn list_issues_project_first_page_replays() {
    replay("list_issues_project_first_page", |c| {
        list_intake_issues(c, &s(&["p1"]), None, None, &[]).map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_project_continuation_replays() {
    replay("list_issues_project_continuation", |c| {
        let first = list_intake_issues(c, &s(&["p1"]), None, None, &[])?;
        let second = list_intake_issues(c, &s(&["p1"]), None, first.next_cursor.as_deref(), &[])?;
        Ok(json!({ "first": page_json(&first), "second": page_json(&second) }))
    });
}

#[test]
fn list_issues_mixed_dedupe_replays() {
    replay("list_issues_mixed_dedupe", |c| {
        list_intake_issues(c, &s(&["p1", "linear-team:t1"]), None, None, &[]).map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_mixed_cursor_roundtrip_replays() {
    replay("list_issues_mixed_cursor_roundtrip", |c| {
        list_intake_issues(c, &s(&["p1", "linear-team:t1"]), None, None, &[]).map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_garbage_cursor_is_invalid_before_any_request() {
    replay("list_issues_garbage_cursor", |c| {
        list_intake_issues(c, &s(&["p1"]), None, Some("%%%not-a-cursor"), &[])
            .map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_foreign_cursor_is_invalid_before_any_request() -> Result<(), LinearError> {
    let minted = encode_list_cursor(Some("cur-A"), None, &s(&["p1"]), &s(&["p1"]))
        .ok_or(LinearError::NoData)?;
    replay("list_issues_foreign_cursor", |c| {
        list_intake_issues(c, &s(&["p2"]), None, Some(&minted), &[]).map(|p| page_json(&p))
    });
    Ok(())
}

#[test]
fn list_issues_stale_end_cursor_replays() {
    replay("list_issues_stale_end_cursor", |c| {
        list_intake_issues(c, &s(&["p1"]), None, None, &[]).map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_stale_end_cursor_repeat_is_invalid_before_any_request() {
    replay("list_issues_stale_end_cursor_repeat", |c| {
        list_intake_issues(c, &s(&["p1"]), None, Some("x"), &[]).map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_empty_sources_make_no_request() {
    replay("list_issues_empty_sources_no_request", |c| {
        list_intake_issues(c, &[], None, None, &[]).map(|p| page_json(&p))
    });
}

#[test]
fn list_issues_labels_are_normalized_on_the_wire() {
    replay("list_issues_labels_normalized", |c| {
        list_intake_issues(c, &s(&["p1"]), None, None, &s(&[" bug ", "bug", "", "  "]))
            .map(|p| page_json(&p))
    });
}

#[test]
fn list_items_drops_team_only_issue_without_project_source() {
    replay(
        "list_issues_team_only_null_project_dropped_by_listItems",
        |c| {
            let page = list_items(c, &s(&["linear-team:t1"]), None, None)?;
            Ok(json!({ "items": page.items, "nextCursor": page.next_cursor }))
        },
    );
}

#[test]
fn team_issue_outside_selected_teams_is_refused() {
    replay("list_issues_team_issue_outside_selection", |c| {
        list_intake_issues(c, &s(&["linear-team:t1"]), None, None, &[]).map(|p| page_json(&p))
    });
}
