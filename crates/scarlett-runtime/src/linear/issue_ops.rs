use serde_json::{Value, json};

use crate::linear::error::LinearError;
use crate::linear::graphql::Client;
use crate::linear::intake::{IntakeIssue, LinearIssue, to_linear_issue};

const ISSUE_COMMENTS_PAGE_SIZE: u32 = 50;
const ISSUE_COMMENTS_MAX_PAGES: u32 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    pub author: Option<String>,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetail {
    pub issue: LinearIssue,
    pub description: Option<String>,
    pub comments: Vec<IssueComment>,
}

#[derive(Debug, Clone, Copy)]
pub enum StateMatch<'a> {
    Type(&'a str),
    Name(&'a str),
}

fn require_oauth(connection_type: &str) -> Result<(), LinearError> {
    if connection_type == "oauth" {
        Ok(())
    } else {
        Err(LinearError::NotOAuthConnection)
    }
}

pub fn fetch_issue_detail(
    client: &Client<'_>,
    id_or_identifier: &str,
) -> Result<Option<IssueDetail>, LinearError> {
    let Some(node) = client.get_issue(id_or_identifier, ISSUE_COMMENTS_PAGE_SIZE)? else {
        return Ok(None);
    };
    let issue = to_linear_issue(&node)?;
    let description = node
        .get("description")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned);
    let page = node.get("comments").unwrap_or(&Value::Null);
    let mut nodes = client.collect_issue_comments(
        &issue.id,
        page,
        ISSUE_COMMENTS_MAX_PAGES,
        ISSUE_COMMENTS_PAGE_SIZE,
    )?;
    nodes.sort_by(|a, b| created_at(a).cmp(created_at(b)));
    let comments = nodes
        .iter()
        .map(|node| IssueComment {
            author: node
                .get("user")
                .and_then(|user| user.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            body: node
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            created_at: created_at(node).to_owned(),
        })
        .collect();
    Ok(Some(IssueDetail {
        issue,
        description,
        comments,
    }))
}

fn created_at(comment: &Value) -> &str {
    comment
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub fn get_intake_issue(
    client: &Client<'_>,
    connection_type: &str,
    id_or_identifier: &str,
) -> Result<Option<Value>, LinearError> {
    require_oauth(connection_type)?;
    let Some(detail) = fetch_issue_detail(client, id_or_identifier)? else {
        return Ok(None);
    };
    let comment_count = detail.comments.len();
    let comments: Vec<Value> = detail
        .comments
        .into_iter()
        .map(|comment| {
            json!({
                "author": comment.author,
                "body": comment.body,
                "createdAt": comment.created_at,
            })
        })
        .collect();
    let mut out = IntakeIssue::from_issue(detail.issue).to_json();
    if let Value::Object(map) = &mut out {
        map.insert("description".into(), json!(detail.description));
        map.insert("commentCount".into(), json!(comment_count));
        map.insert("comments".into(), Value::Array(comments));
    }
    Ok(Some(out))
}

pub fn create_intake_comment(
    client: &Client<'_>,
    connection_type: &str,
    id_or_identifier: &str,
    body: &str,
) -> Result<Option<Value>, LinearError> {
    require_oauth(connection_type)?;
    let Some(issue_id) = client.resolve_issue_id(id_or_identifier)? else {
        return Ok(None);
    };
    let comment = client.create_comment(&issue_id, body)?;
    Ok(Some(json!({
        "id": comment.get("id"),
        "url": comment.get("url"),
    })))
}

pub fn update_intake_issue(
    client: &Client<'_>,
    connection_type: &str,
    id_or_identifier: &str,
    target: StateMatch<'_>,
) -> Result<Option<Value>, LinearError> {
    require_oauth(connection_type)?;
    let Some(detail) = fetch_issue_detail(client, id_or_identifier)? else {
        return Ok(None);
    };
    let Some(team_key) = detail.issue.team_key.clone() else {
        return Ok(None);
    };
    let states = client.list_workflow_states(&team_key)?;
    let found = states.iter().find(|state| match target {
        StateMatch::Type(wanted) => state.get("type").and_then(Value::as_str) == Some(wanted),
        StateMatch::Name(wanted) => state
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| name.to_lowercase() == wanted.to_lowercase()),
    });
    let Some(target_state) = found else {
        return Ok(None);
    };
    let state_id = target_state
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let state_name = target_state
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if detail.issue.state.as_deref() == Some(state_name) {
        return Ok(Some(IntakeIssue::from_issue(detail.issue).to_json()));
    }
    client.update_issue_state(&detail.issue.id, state_id)?;
    let Some(fresh) = fetch_issue_detail(client, &detail.issue.id)? else {
        return Ok(None);
    };
    Ok(Some(IntakeIssue::from_issue(fresh.issue).to_json()))
}
