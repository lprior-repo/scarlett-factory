//! Replays captured single-issue intake scenarios (`get_issue_*`,
//! `create_comment_*`, `update_issue_*`) from `tests/fixtures/linear-intake-ops.json`
//! through `factory_linear::issue_ops`. Each request is checked against the recording.

mod common;

use common::*;
use factory_linear::issue_ops::{
    StateMatch, create_intake_comment, get_intake_issue, update_intake_issue,
};
use serde_json::Value;

/// `None` (a missing issue) replays as the recorded `null` value.
fn or_null(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

#[test]
fn get_issue_found_sorts_comments_replays() {
    replay("get_issue_found_sorts_comments", |c| {
        get_intake_issue(c, "oauth", "ENG-1").map(or_null)
    });
}

#[test]
fn get_issue_blank_description_is_null_replays() {
    replay("get_issue_blank_description_is_null", |c| {
        get_intake_issue(c, "oauth", "i1").map(or_null)
    });
}

#[test]
fn get_issue_not_found_is_null_replays() {
    replay("get_issue_not_found_is_null", |c| {
        get_intake_issue(c, "oauth", "ENG-404").map(or_null)
    });
}

#[test]
fn get_issue_rate_limited_replays() {
    replay("get_issue_rate_limited", |c| {
        get_intake_issue(c, "oauth", "ENG-1").map(or_null)
    });
}

#[test]
fn get_issue_non_oauth_refused_replays() {
    replay("get_issue_non_oauth_refused", |c| {
        get_intake_issue(c, "api-key", "ENG-1").map(or_null)
    });
}

#[test]
fn create_comment_resolves_identifier_replays() {
    replay("create_comment_resolves_identifier", |c| {
        create_intake_comment(c, "oauth", "ENG-1", "hello").map(or_null)
    });
}

#[test]
fn create_comment_unknown_issue_is_null_replays() {
    replay("create_comment_unknown_issue_is_null", |c| {
        create_intake_comment(c, "oauth", "ENG-404", "hello").map(or_null)
    });
}

#[test]
fn create_comment_not_accepted_replays() {
    replay("create_comment_not_accepted", |c| {
        create_intake_comment(c, "oauth", "i1", "hello").map(or_null)
    });
}

#[test]
fn create_comment_non_oauth_refused_replays() {
    replay("create_comment_non_oauth_refused", |c| {
        create_intake_comment(c, "api-key", "i1", "x").map(or_null)
    });
}

#[test]
fn update_issue_by_type_moves_state_replays() {
    replay("update_issue_by_type_moves_state", |c| {
        update_intake_issue(c, "oauth", "i1", StateMatch::Type("completed")).map(or_null)
    });
}

#[test]
fn update_issue_by_name_is_case_insensitive_replays() {
    replay("update_issue_by_name_is_case_insensitive", |c| {
        update_intake_issue(c, "oauth", "i1", StateMatch::Name("BACKLOG")).map(or_null)
    });
}

#[test]
fn update_issue_same_state_skips_write_replays() {
    replay("update_issue_same_state_skips_write", |c| {
        update_intake_issue(c, "oauth", "i1", StateMatch::Name("in progress")).map(or_null)
    });
}

#[test]
fn update_issue_no_matching_state_is_null_replays() {
    replay("update_issue_no_matching_state_is_null", |c| {
        update_intake_issue(c, "oauth", "i1", StateMatch::Type("canceled")).map(or_null)
    });
}

#[test]
fn update_issue_without_team_is_null_replays() {
    replay("update_issue_without_team_is_null", |c| {
        update_intake_issue(c, "oauth", "i1", StateMatch::Type("completed")).map(or_null)
    });
}

#[test]
fn update_issue_not_accepted_replays() {
    replay("update_issue_not_accepted", |c| {
        update_intake_issue(c, "oauth", "i1", StateMatch::Type("completed")).map(or_null)
    });
}

#[test]
fn update_issue_missing_issue_is_null_replays() {
    replay("update_issue_missing_issue_is_null", |c| {
        update_intake_issue(c, "oauth", "ENG-404", StateMatch::Type("completed")).map(or_null)
    });
}

#[test]
fn update_issue_non_oauth_refused_replays() {
    replay("update_issue_non_oauth_refused", |c| {
        update_intake_issue(c, "api-key", "i1", StateMatch::Type("completed")).map(or_null)
    });
}
