//! Linear GraphQL operations. Port of `integrations/linear/graphql.js`.
//! Results keep the JSON shapes the JS returned, so replay tests compare
//! values directly. Fields JS would read as `undefined` come back as `null`.

use serde_json::{Map, Value, json};

use crate::error::LinearError;
use crate::queries::{COMMENT_FIELDS, ISSUE_FIELDS, PAGE_INFO, PROJECTS, TEAMS};
use crate::transport::{LinearHttp, run, truthy};

/// The workflow state types Factory treats as open work.
pub const ACTIVE_ISSUE_STATE_TYPES: [&str; 4] = ["triage", "backlog", "unstarted", "started"];

/// A bearer-authenticated GraphQL client over an injected HTTP seam.
pub struct Client<'a> {
    pub http: &'a dyn LinearHttp,
    pub access_token: &'a str,
}

/// Filters for [`Client::list_issues`]. Empty lists narrow nothing, as in JS.
#[derive(Default)]
pub struct IssueFilter<'a> {
    pub state_types: Option<&'a [String]>,
    pub project_ids: &'a [String],
    pub team_ids: &'a [String],
    pub labels: &'a [String],
}

impl Client<'_> {
    fn run(&self, query: &str, variables: Value) -> Result<Value, LinearError> {
        run(self.http, self.access_token, query, variables)
    }

    pub fn viewer(&self) -> Result<Value, LinearError> {
        let data = self.run(
            "query Viewer { viewer { id organization { id name urlKey } } }",
            json!({}),
        )?;
        let viewer = child(&data, "viewer")?;
        let organization = child(viewer, "organization")?;
        Ok(json!({
            "appUserId": pick_one(viewer, "id"),
            "workspace": {
                "id": pick_one(organization, "id"),
                "name": pick_one(organization, "name"),
                "urlKey": pick_one(organization, "urlKey"),
            },
        }))
    }

    /// One page of projects. Mirrors `listProjects`.
    pub fn list_projects(&self, first: u32, after: Option<&str>) -> Result<Value, LinearError> {
        let data = self.run(PROJECTS, page_variables(first, after))?;
        let projects = child(&data, "projects")?;
        let nodes = nodes_of(projects)?
            .iter()
            .map(|node| {
                let teams = nodes_of(child(node, "teams")?)?
                    .iter()
                    .map(|team| pick(team, &["id", "key", "name"]))
                    .collect::<Vec<_>>();
                Ok(json!({
                    "id": pick_one(node, "id"),
                    "name": pick_one(node, "name"),
                    "state": pick_one(node, "state"),
                    "teams": teams,
                }))
            })
            .collect::<Result<Vec<_>, LinearError>>()?;
        Ok(json!({ "nodes": nodes, "pageInfo": pick_one(projects, "pageInfo") }))
    }

    /// One page of teams. Mirrors `listTeams`.
    pub fn list_teams(&self, first: u32, after: Option<&str>) -> Result<Value, LinearError> {
        let data = self.run(TEAMS, page_variables(first, after))?;
        let teams = child(&data, "teams")?;
        let nodes = nodes_of(teams)?
            .iter()
            .map(|team| pick(team, &["id", "key", "name"]))
            .collect::<Vec<_>>();
        Ok(json!({ "nodes": nodes, "pageInfo": pick_one(teams, "pageInfo") }))
    }

    /// Every project, following pages up to `max_pages`. Mirrors `listAllProjects`.
    pub fn list_all_projects(
        &self,
        max_pages: u32,
        page_size: u32,
    ) -> Result<Vec<Value>, LinearError> {
        collect_pages(max_pages, |after| self.list_projects(page_size, after))
    }

    /// Every team, following pages up to `max_pages`. Mirrors `listAllTeams`.
    pub fn list_all_teams(
        &self,
        max_pages: u32,
        page_size: u32,
    ) -> Result<Vec<Value>, LinearError> {
        collect_pages(max_pages, |after| self.list_teams(page_size, after))
    }

    /// One page of issues, most recently updated first. Mirrors `listIssues`.
    pub fn list_issues(
        &self,
        first: u32,
        after: Option<&str>,
        filter: &IssueFilter<'_>,
    ) -> Result<Value, LinearError> {
        let state_types: Vec<String> = match filter.state_types {
            Some(types) => types.to_vec(),
            None => ACTIVE_ISSUE_STATE_TYPES
                .iter()
                .map(|t| (*t).to_owned())
                .collect(),
        };
        let projects = non_empty(filter.project_ids);
        let teams = non_empty(filter.team_ids);
        let labels = non_empty(filter.labels);

        let mut declared = String::from("$first: Int!, $after: String, $stateTypes: [String!]");
        let mut narrowing = String::from("state: { type: { in: $stateTypes } }");
        let mut variables = Map::new();
        variables.insert("first".into(), json!(first));
        variables.insert("after".into(), after.map_or(Value::Null, |a| json!(a)));
        variables.insert("stateTypes".into(), json!(state_types));
        if let Some(ids) = projects {
            declared.push_str(", $projectIds: [ID!]");
            narrowing.push_str(", project: { id: { in: $projectIds } }");
            variables.insert("projectIds".into(), json!(ids));
        }
        if let Some(ids) = teams {
            declared.push_str(", $teamIds: [ID!]");
            narrowing.push_str(", team: { id: { in: $teamIds } }");
            variables.insert("teamIds".into(), json!(ids));
        }
        if let Some(names) = labels {
            declared.push_str(", $labels: [String!]");
            narrowing.push_str(", labels: { name: { in: $labels } }");
            variables.insert("labels".into(), json!(names));
        }
        let query = format!(
            "query Intake({declared}) {{\n      issues(first: $first, after: $after, orderBy: updatedAt, filter: {{ {narrowing} }}) {{\n        nodes {{ {ISSUE_FIELDS} }}\n        {PAGE_INFO}\n      }}\n    }}"
        );

        let data = self.run(&query, Value::Object(variables))?;
        let issues = child(&data, "issues")?;
        let page_info = pick_one(issues, "pageInfo");
        let info = PageInfo::of(&page_info);
        if info.has_next && info.end.as_deref().is_none_or(|end| Some(end) == after) {
            return Err(LinearError::InvalidCursor);
        }
        let nodes = nodes_of(issues)?
            .iter()
            .map(to_issue)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({ "nodes": nodes, "pageInfo": page_info }))
    }

    /// One issue with its first page of comments; `None` when it doesn't exist.
    pub fn get_issue(
        &self,
        id_or_identifier: &str,
        comments_first: u32,
    ) -> Result<Option<Value>, LinearError> {
        let query = format!(
            "query IssueDetail($id: String!, $commentsFirst: Int!) {{\n        issue(id: $id) {{\n          {ISSUE_FIELDS}\n          comments(first: $commentsFirst) {{ nodes {{ {COMMENT_FIELDS} }} {PAGE_INFO} }}\n        }}\n      }}"
        );
        let variables = json!({ "id": id_or_identifier, "commentsFirst": comments_first });
        let data = match self.run(&query, variables) {
            Ok(data) => data,
            Err(error) if error.is_root_not_found("issue") => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(issue) = data.get("issue").filter(|v| truthy(v)) else {
            return Ok(None);
        };
        let mut mapped = to_issue(issue)?;
        if let Value::Object(map) = &mut mapped {
            map.insert(
                "comments".into(),
                to_comment_page(child(issue, "comments")?)?,
            );
        }
        Ok(Some(mapped))
    }

    /// One page of an issue's comments; `None` when the issue doesn't exist.
    pub fn list_issue_comments(
        &self,
        id_or_identifier: &str,
        first: u32,
        after: &str,
    ) -> Result<Option<Value>, LinearError> {
        let query = format!(
            "query IssueComments($id: String!, $first: Int!, $after: String!) {{\n        issue(id: $id) {{\n          comments(first: $first, after: $after) {{ nodes {{ {COMMENT_FIELDS} }} {PAGE_INFO} }}\n        }}\n      }}"
        );
        let variables = json!({ "id": id_or_identifier, "first": first, "after": after });
        let data = match self.run(&query, variables) {
            Ok(data) => data,
            Err(error) if error.is_root_not_found("issue") => return Ok(None),
            Err(error) => return Err(error),
        };
        match data.get("issue").filter(|v| truthy(v)) {
            Some(issue) => Ok(Some(to_comment_page(child(issue, "comments")?)?)),
            None => Ok(None),
        }
    }

    /// Every comment of an issue, following `first_page` up to `max_pages`. Mirrors `collectIssueComments`.
    pub fn collect_issue_comments(
        &self,
        id_or_identifier: &str,
        first_page: &Value,
        max_pages: u32,
        page_size: u32,
    ) -> Result<Vec<Value>, LinearError> {
        let mut nodes = nodes_of(first_page)?.clone();
        let first = PageInfo::of(&pick_one(first_page, "pageInfo"));
        let (mut has_next, mut end) = (first.has_next, first.end);
        if has_next && end.is_none() {
            return Err(LinearError::InvalidCursor);
        }
        let mut page = 1;
        while has_next && page < max_pages {
            let Some(cursor) = end.clone() else { break };
            let Some(comments) = self.list_issue_comments(id_or_identifier, page_size, &cursor)?
            else {
                break;
            };
            nodes.extend(nodes_of(&comments)?.iter().cloned());
            let info = PageInfo::of(&pick_one(&comments, "pageInfo"));
            if info.has_next && info.end.as_deref().is_none_or(|next| next == cursor) {
                return Err(LinearError::InvalidCursor);
            }
            has_next = info.has_next;
            end = info.end;
            page += 1;
        }
        Ok(nodes)
    }

    /// Resolve an identifier (`ENG-123`) or UUID to the issue UUID; `None` when it doesn't exist.
    pub fn resolve_issue_id(&self, id_or_identifier: &str) -> Result<Option<String>, LinearError> {
        let variables = json!({ "id": id_or_identifier });
        let data = match self.run(
            "query IssueId($id: String!) { issue(id: $id) { id } }",
            variables,
        ) {
            Ok(data) => data,
            Err(error) if error.is_root_not_found("issue") => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(data
            .get("issue")
            .and_then(|issue| issue.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    /// Post a comment. `issue_id` must be the UUID. Mirrors `createComment`.
    pub fn create_comment(&self, issue_id: &str, body: &str) -> Result<Value, LinearError> {
        let query = format!(
            "mutation CommentCreate($input: CommentCreateInput!) {{\n      commentCreate(input: $input) {{ success comment {{ {COMMENT_FIELDS} }} }}\n    }}"
        );
        let data = self.run(
            &query,
            json!({ "input": { "issueId": issue_id, "body": body } }),
        )?;
        let result = child(&data, "commentCreate").map_err(|_| LinearError::DidNotAcceptComment)?;
        match result.get("comment").filter(|c| truthy(c)) {
            Some(comment) if truthy(&pick_one(result, "success")) => to_comment(comment),
            _ => Err(LinearError::DidNotAcceptComment),
        }
    }

    /// Move an issue to a workflow state. `issue_id` must be the UUID. Mirrors `updateIssueState`.
    pub fn update_issue_state(&self, issue_id: &str, state_id: &str) -> Result<(), LinearError> {
        let query = "mutation UpdateIssueState($id: String!, $stateId: String!) {\n      issueUpdate(id: $id, input: { stateId: $stateId }) { success }\n    }";
        let data = self.run(query, json!({ "id": issue_id, "stateId": state_id }))?;
        let accepted = data
            .get("issueUpdate")
            .is_some_and(|update| truthy(&pick_one(update, "success")));
        if accepted {
            Ok(())
        } else {
            Err(LinearError::DidNotAcceptIssueUpdate)
        }
    }

    /// A team's workflow states; empty when the team doesn't exist. Mirrors `listWorkflowStates`.
    pub fn list_workflow_states(&self, team_id: &str) -> Result<Vec<Value>, LinearError> {
        let query = "query TeamStates($teamId: String!) {\n      team(id: $teamId) { id states(first: 100) { nodes { id name type position } } }\n    }";
        let data = self.run(query, json!({ "teamId": team_id }))?;
        let Some(team) = data.get("team").filter(|t| truthy(t)) else {
            return Ok(Vec::new());
        };
        let resolved = team
            .get("id")
            .filter(|id| truthy(id))
            .cloned()
            .unwrap_or_else(|| json!(team_id));
        nodes_of(child(team, "states")?)?
            .iter()
            .map(|state| {
                let mut out = pick(state, &["id", "name", "type", "position"]);
                if let Value::Object(map) = &mut out {
                    map.insert("teamId".into(), resolved.clone());
                }
                Ok(out)
            })
            .collect()
    }
}

/// `pageInfo` as the JS read it: `hasNextPage` truthy, `endCursor` a non-empty string.
struct PageInfo {
    has_next: bool,
    end: Option<String>,
}

impl PageInfo {
    fn of(page_info: &Value) -> Self {
        Self {
            has_next: page_info.get("hasNextPage").is_some_and(truthy),
            end: page_info
                .get("endCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        }
    }
}

/// Follow `pageInfo` until the last page, stopping at `max_pages`; a repeated cursor is invalid.
fn collect_pages(
    max_pages: u32,
    mut fetch: impl FnMut(Option<&str>) -> Result<Value, LinearError>,
) -> Result<Vec<Value>, LinearError> {
    let mut nodes = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..max_pages {
        let result = fetch(after.as_deref())?;
        nodes.extend(nodes_of(&result)?.iter().cloned());
        let info = PageInfo::of(&pick_one(&result, "pageInfo"));
        if !info.has_next {
            break;
        }
        match info.end {
            Some(end) if Some(end.as_str()) != after.as_deref() => after = Some(end),
            _ => return Err(LinearError::InvalidCursor),
        }
    }
    Ok(nodes)
}

/// Mirrors `toIssue`: labels flattened to `{id, name}`; project, assignee and creator null-filled.
fn to_issue(node: &Value) -> Result<Value, LinearError> {
    let mut out = node.as_object().cloned().ok_or(LinearError::NoData)?;
    let labels = nodes_of(child(node, "labels")?)?
        .iter()
        .map(|label| pick(label, &["id", "name"]))
        .collect::<Vec<_>>();
    out.insert("labels".into(), Value::Array(labels));
    for key in ["project", "assignee", "creator"] {
        out.insert(key.into(), nullish(node.get(key)));
    }
    Ok(Value::Object(out))
}

/// Mirrors `toComment`: user and parent null-filled.
fn to_comment(node: &Value) -> Result<Value, LinearError> {
    let mut out = node.as_object().cloned().ok_or(LinearError::NoData)?;
    out.insert("user".into(), nullish(node.get("user")));
    out.insert("parent".into(), nullish(node.get("parent")));
    Ok(Value::Object(out))
}

/// Mirrors `toCommentPage`.
fn to_comment_page(page: &Value) -> Result<Value, LinearError> {
    let nodes = nodes_of(page)?
        .iter()
        .map(to_comment)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "nodes": nodes, "pageInfo": pick_one(page, "pageInfo") }))
}

/// `Some` only for a non-empty list: the JS sent these filters only when present.
fn non_empty(values: &[String]) -> Option<&[String]> {
    (!values.is_empty()).then_some(values)
}

/// Pagination variables; `after` is omitted when absent or empty, as in JS.
fn page_variables(first: u32, after: Option<&str>) -> Value {
    match after.filter(|a| !a.is_empty()) {
        Some(after) => json!({ "first": first, "after": after }),
        None => json!({ "first": first }),
    }
}

fn child<'v>(value: &'v Value, key: &str) -> Result<&'v Value, LinearError> {
    value.get(key).ok_or(LinearError::NoData)
}

fn nodes_of(value: &Value) -> Result<&Vec<Value>, LinearError> {
    child(value, "nodes")?.as_array().ok_or(LinearError::NoData)
}

fn pick_one(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

fn nullish(value: Option<&Value>) -> Value {
    match value {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::Null,
    }
}

/// Copies only the keys present on `value`, as JS spread-then-read does.
fn pick(value: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for key in keys {
        if let Some(v) = value.get(*key) {
            out.insert((*key).to_owned(), v.clone());
        }
    }
    Value::Object(out)
}
