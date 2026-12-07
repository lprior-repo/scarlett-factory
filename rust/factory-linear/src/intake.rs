//! Intake-level Linear operations: source listing, routed project/team issue
//! listing, and intake items. Port of `LinearIntegration.intake` (`listSources`,
//! `listItems`, `#listIntakeIssues`, `listActiveIssues`) and the mapping helpers
//! `toLinearIssue` / `linearIssueToIntakeIssue` in `integration.js`.

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::error::LinearError;
use crate::graphql::{Client, IssueFilter};
use crate::source_set::{
    Resume, decode_list_cursor, dedupe_issues, encode_list_cursor, encode_team_source_id,
    split_source_ids,
};

const LINEAR_ISSUES_PAGE_SIZE: u32 = 30;
const LINEAR_PROJECTS_PAGE_SIZE: u32 = 100;
const LINEAR_PROJECTS_MAX_PAGES: u32 = 20;
const LINEAR_TEAMS_PAGE_SIZE: u32 = 100;
const LINEAR_TEAMS_MAX_PAGES: u32 = 20;

/// One Linear issue, as `toLinearIssue` shapes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearIssue {
    pub id: String,
    pub project_id: Option<String>,
    pub identifier: String,
    pub title: String,
    pub url: String,
    pub state: Option<String>,
    pub state_type: Option<String>,
    pub priority_label: Option<String>,
    pub assignee: Option<String>,
    pub creator: Option<String>,
    pub team_key: Option<String>,
    pub team_id: Option<String>,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// An issue routed to one source (`linearIssueToIntakeIssue`, plus `sourceId`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeIssue {
    pub source_id: Option<String>,
    pub issue: LinearIssue,
}

/// One page of routed intake issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakePage {
    pub issues: Vec<IntakeIssue>,
    pub next_cursor: Option<String>,
}

/// One page of intake items (`intake.listItems`).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemsPage {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// One page of one stream (a project set or a team set).
struct StreamPage {
    issues: Vec<LinearIssue>,
    next_cursor: Option<String>,
}

fn required_str(node: &Value, key: &str) -> Result<String, LinearError> {
    node.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(LinearError::NoData)
}

fn optional_str(node: &Value, path: &[&str]) -> Option<String> {
    let mut current = node;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str().map(str::to_owned)
}

/// Maps one `list_issues` node (already in the GraphQL-flattened shape) to a
/// `LinearIssue`, as `toLinearIssue` does.
pub fn to_linear_issue(node: &Value) -> Result<LinearIssue, LinearError> {
    let labels = node
        .get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| optional_str(label, &["name"]))
                .collect()
        })
        .unwrap_or_default();
    Ok(LinearIssue {
        id: required_str(node, "id")?,
        project_id: optional_str(node, &["project", "id"]),
        identifier: required_str(node, "identifier")?,
        title: required_str(node, "title")?,
        url: required_str(node, "url")?,
        state: optional_str(node, &["state", "name"]),
        state_type: optional_str(node, &["state", "type"]),
        priority_label: optional_str(node, &["priorityLabel"]),
        assignee: optional_str(node, &["assignee", "name"]),
        creator: optional_str(node, &["creator", "name"]),
        team_key: optional_str(node, &["team", "key"]),
        team_id: optional_str(node, &["team", "id"]),
        labels,
        created_at: required_str(node, "createdAt")?,
        updated_at: required_str(node, "updatedAt")?,
    })
}

impl IntakeIssue {
    /// A project-stream issue is routed to its own project.
    fn from_project_issue(issue: LinearIssue) -> Self {

    /// Routes an issue to its own project, as `linearIssueToIntakeIssue` does.
    pub fn from_issue(issue: LinearIssue) -> Self {
        Self {
            source_id: issue.project_id.clone(),
            issue,
        }
    }

    /// The JS `linearIssueToIntakeIssue` shape, plus `sourceId`.
    pub fn to_json(&self) -> Value {
        let i = &self.issue;
        json!({
            "id": i.id,
            "sourceId": self.source_id,
            "projectId": i.project_id,
            "identifier": i.identifier,
            "title": i.title,
            "url": i.url,
            "author": i.creator,
            "state": i.state,
            "stateType": i.state_type,
            "priority": i.priority_label,
            "assignee": i.assignee,
            "source": i.team_key,
            "labels": i.labels,
            "commentCount": null,
            "createdAt": i.created_at,
            "updatedAt": i.updated_at,
        })
    }
}

/// Trims, drops blanks, and de-duplicates keeping first occurrence.
fn normalize_labels(labels: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for label in labels {
        let trimmed = label.trim();
        if !trimmed.is_empty() && !out.iter().any(|known| known == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// One page of active issues for one stream (`listActiveIssues`). The project
/// and team sets are separate calls so their filters are never AND-ed.
fn list_active_issues(
    client: &Client<'_>,
    after: Option<&str>,
    project_ids: &[String],
    labels: &[String],
    team_ids: &[String],
) -> Result<StreamPage, LinearError> {
    let labels = normalize_labels(labels);
    let page = client.list_issues(
        LINEAR_ISSUES_PAGE_SIZE,
        after,
        &IssueFilter {
            state_types: None,
            project_ids,
            team_ids,
            labels: &labels,
        },
    )?;
    let issues = page["nodes"]
        .as_array()
        .ok_or(LinearError::NoData)?
        .iter()
        .map(to_linear_issue)
        .collect::<Result<Vec<_>, _>>()?;
    let info = &page["pageInfo"];
    let next_cursor = if info["hasNextPage"].as_bool() == Some(true) {
        info["endCursor"].as_str().map(str::to_owned)
    } else {
        None
    };
    Ok(StreamPage {
        issues,
        next_cursor,
    })
}

/// The `after` argument for a stream that is not `Done`.
fn resume_after(resume: &Resume) -> Option<&str> {
    match resume {
        Resume::After(cursor) => Some(cursor.as_str()),
        Resume::Start | Resume::Done => None,
    }
}

/// Routed intake issues for `source_ids`. Mirrors `#listIntakeIssues`.
/// `attribution_source_ids` defaults to `source_ids` when absent.
pub fn list_intake_issues(
    client: &Client<'_>,
    source_ids: &[String],
    attribution_source_ids: Option<&[String]>,
    cursor: Option<&str>,
    labels: &[String],
) -> Result<IntakePage, LinearError> {
    if source_ids.is_empty() {
        return Ok(IntakePage {
            issues: Vec::new(),
            next_cursor: None,
        });
    }
    let attribution = attribution_source_ids.unwrap_or(source_ids);
    let split = split_source_ids(source_ids);
    let cursors = decode_list_cursor(cursor, source_ids, attribution)?;

    if split.team_ids.is_empty() {
        if cursors.projects == Resume::Done {
            return Ok(IntakePage {
                issues: Vec::new(),
                next_cursor: None,
            });
        }
        let page = list_active_issues(
            client,
            resume_after(&cursors.projects),
            &split.project_ids,
            labels,
            &[],
        )?;
        let next_cursor =
            encode_list_cursor(page.next_cursor.as_deref(), None, source_ids, attribution);
        return Ok(IntakePage {
            issues: page
                .issues
                .into_iter()
                .map(IntakeIssue::from_project_issue)

                .map(IntakeIssue::from_issue)
                .collect(),
            next_cursor,
        });
    }

    let project_page = if !split.project_ids.is_empty() && cursors.projects != Resume::Done {
        list_active_issues(
            client,
            resume_after(&cursors.projects),
            &split.project_ids,
            labels,
            &[],
        )?
    } else {
        StreamPage {
            issues: Vec::new(),
            next_cursor: None,
        }
    };
    let team_page = if cursors.teams != Resume::Done {
        list_active_issues(
            client,
            resume_after(&cursors.teams),
            &[],
            labels,
            &split.team_ids,
        )?
    } else {
        StreamPage {
            issues: Vec::new(),
            next_cursor: None,
        }
    };

    let attributed_projects: HashSet<String> = split_source_ids(attribution)
        .project_ids
        .into_iter()
        .collect();
    let mut team_issues = Vec::with_capacity(team_page.issues.len());
    for issue in team_page.issues {
        if issue
            .project_id
            .as_ref()
            .is_some_and(|p| attributed_projects.contains(p))
        {
            continue;
        }
        let team_id = issue
            .team_id
            .as_deref()
            .filter(|id| split.team_ids.iter().any(|selected| selected == id))
            .ok_or(LinearError::OutsideSelectedTeams)?;
        team_issues.push(IntakeIssue {
            source_id: Some(encode_team_source_id(team_id)),
            issue,
        });
    }

    let project_issues = project_page
        .issues
        .into_iter()
        .map(IntakeIssue::from_project_issue);

    let project_issues = project_page.issues.into_iter().map(IntakeIssue::from_issue);
    let combined: Vec<IntakeIssue> = project_issues.chain(team_issues).collect();
    let issues = dedupe_issues(
        combined,
        |i| i.issue.id.as_str(),
        |i| i.source_id.as_deref(),
    );
    let next_cursor = encode_list_cursor(
        project_page.next_cursor.as_deref(),
        team_page.next_cursor.as_deref(),
        source_ids,
        attribution,
    );
    Ok(IntakePage {
        issues,
        next_cursor,
    })
}

/// Intake items for `source_ids`. Mirrors `intake.listItems`: an issue without
/// a routed source is dropped, and each item carries Linear's metadata.
pub fn list_items(
    client: &Client<'_>,
    source_ids: &[String],
    attribution_source_ids: Option<&[String]>,
    cursor: Option<&str>,
) -> Result<ItemsPage, LinearError> {
    let page = list_intake_issues(client, source_ids, attribution_source_ids, cursor, &[])?;
    let items = page
        .issues
        .into_iter()
        .filter_map(|routed| {
            let source_id = routed.source_id.filter(|s| !s.is_empty())?;
            let i = routed.issue;
            let mut metadata = json!({
                "identifier": i.identifier,
                "stateType": i.state_type,
                "priority": i.priority_label,
                "team": i.team_key,
            });
            if let (Some(project), Some(map)) = (i.project_id.as_ref(), metadata.as_object_mut()) {
                map.insert("linearProjectId".to_owned(), json!(project));
            }
            Some(json!({
                "source": { "type": "issue", "externalId": i.id, "url": i.url },
                "sourceId": source_id,
                "title": format!("{}: {}", i.identifier, i.title),
                "status": i.state.unwrap_or_default(),
                "labels": i.labels,
                "assignee": i.assignee,
                "createdAt": i.created_at,
                "updatedAt": i.updated_at,
                "metadata": metadata,
            }))
        })
        .collect();
    Ok(ItemsPage {
        items,
        next_cursor: page.next_cursor,
    })
}

/// The Settings intake-source picker: every project, then every team as
/// `linear-team:<id>`. Mirrors `intake.listSources` (the caller supplies the
/// connection check; with no connection JS returns `[]` before any request).
pub fn list_sources(client: &Client<'_>) -> Result<Vec<Value>, LinearError> {
    let projects =
        client.list_all_projects(LINEAR_PROJECTS_MAX_PAGES, LINEAR_PROJECTS_PAGE_SIZE)?;
    let teams = client.list_all_teams(LINEAR_TEAMS_MAX_PAGES, LINEAR_TEAMS_PAGE_SIZE)?;
    let mut sources = Vec::with_capacity(projects.len() + teams.len());
    for project in &projects {
        sources.push(json!({
            "id": required_str(project, "id")?,
            "name": required_str(project, "name")?,
            "type": "project",
        }));
    }
    for team in &teams {
        let id = required_str(team, "id")?;
        sources.push(json!({
            "id": encode_team_source_id(&id),
            "name": required_str(team, "name")?,
            "type": "team",
            "metadata": { "teamKey": optional_str(team, &["key"]) },
        }));
    }
    Ok(sources)
}
