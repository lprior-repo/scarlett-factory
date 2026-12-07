//! Replays captured GraphQL scenarios from `tests/fixtures/linear-replay.json`
//! through the real `Client` operations. The scripted transport checks every
//! outbound request (URL, bearer header, query text, variables) against the
//! recording, then returns the recorded response.

mod common;

use common::*;
use factory_linear::error::LinearError;
use factory_linear::graphql::Client;
use serde_json::Value;

/// Like [`replay`] for operations whose recorded value is `null` on absence.
fn replay_optional(name: &str, op: impl FnOnce(&Client<'_>) -> Result<Option<Value>, LinearError>) {
    replay(name, |client| {
        op(client).map(|value| value.unwrap_or(Value::Null))
    });
}

#[test]
fn gql_viewer_replays() {
    replay("gql_viewer", |c| c.viewer());
}

#[test]
fn gql_resolve_issue_found_replays() {
    replay_optional("gql_resolve_issue_found", |c| {
        Ok(c.resolve_issue_id("ENG-1")?.map(Value::from))
    });
}

#[test]
fn gql_resolve_issue_not_found_replays() {
    replay_optional("gql_resolve_issue_not_found", |c| {
        Ok(c.resolve_issue_id("ENG-999")?.map(Value::from))
    });
}

#[test]
fn gql_create_comment_success_replays() {
    replay("gql_create_comment_success", |c| {
        c.create_comment("uuid-1", "hello")
    });
}

#[test]
fn gql_create_comment_refused_replays() {
    replay("gql_create_comment_refused", |c| {
        c.create_comment("uuid-1", "hello")
    });
}

#[test]
fn gql_update_state_success_replays() {
    replay("gql_update_state_success", |c| {
        c.update_issue_state("uuid-1", "s-done")
            .map(|()| Value::Null)
    });
}

#[test]
fn gql_update_state_refused_replays() {
    replay("gql_update_state_refused", |c| {
        c.update_issue_state("uuid-1", "s-done")
            .map(|()| Value::Null)
    });
}

#[test]
fn gql_workflow_states_replays() {
    replay("gql_workflow_states", |c| {
        c.list_workflow_states("ENG").map(Value::Array)
    });
}

#[test]
fn gql_workflow_states_team_missing_replays() {
    replay("gql_workflow_states_team_missing", |c| {
        c.list_workflow_states("NOPE").map(Value::Array)
    });
}

#[test]
fn get_issue_found_replays() {
    replay_optional("get_issue_found", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_root_not_found_is_null_replays() {
    replay_optional("get_issue_root_not_found_is_null", |c| {
        c.get_issue("ENG-404", 50)
    });
}

#[test]
fn get_issue_nested_not_found_throws_replays() {
    replay_optional("get_issue_nested_not_found_throws", |c| {
        c.get_issue("ENG-1", 50)
    });
}

#[test]
fn get_issue_ratelimit_http_429_replays() {
    replay_optional("get_issue_ratelimit_http_429", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_body_ratelimited_replays() {
    replay_optional("get_issue_body_ratelimited", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_http_500_with_message_replays() {
    replay_optional("get_issue_http_500_with_message", |c| {
        c.get_issue("ENG-1", 50)
    });
}

#[test]
fn get_issue_no_data_replays() {
    replay_optional("get_issue_no_data", |c| c.get_issue("ENG-1", 50));
}
