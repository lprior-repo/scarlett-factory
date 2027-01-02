use serde_json::{Map, Value, json};

use crate::linear::error::LinearError;
use crate::linear::queries::{
    COMMENT_CREATE, ISSUE_DETAIL, ISSUE_FIELDS, PAGE_INFO, PROJECTS, TEAMS, UPDATE_ISSUE_STATE,
    VIEWER,
};
use crate::linear::transport::{LinearHttp, run};

pub const ACTIVE_ISSUE_STATE_TYPES: [&str; 4] = ["triage", "backlog", "unstarted", "started"];

pub struct Client<'a> {
    pub http: &'a dyn LinearHttp,
    pub access_token: &'a str,
}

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
        let data = self.run(VIEWER, json!({}))?;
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

    pub fn list_teams(&self, first: u32, after: Option<&str>) -> Result<Value, LinearError> {
        let data = self.run(TEAMS, page_variables(first, after))?;
        let teams = child(&data, "teams")?;
        let nodes = nodes_of(teams)?
            .iter()
            .map(|team| pick(team, &["id", "key", "name"]))
            .collect::<Vec<_>>();
        Ok(json!({ "nodes": nodes, "pageInfo": pick_one(teams, "pageInfo") }))
    }

    pub fn list_all_projects(
        &self,
        max_pages: u32,
        page_size: u32,
    ) -> Result<Vec<Value>, LinearError> {
        collect_pages(max_pages, |after| self.list_projects(page_size, after))
    }

    pub fn list_all_teams(
        &self,
        max_pages: u32,
        page_size: u32,
    ) -> Result<Vec<Value>, LinearError> {
        collect_pages(max_pages, |after| self.list_teams(page_size, after))
    }

    pub fn list_issues(
        &self,
        first: u32,
        after: Option<&str>,
        filter: &IssueFilter<'_>,
    ) -> Result<Value, LinearError> {
        let state_types: Vec<&str> = match filter.state_types {
            Some(types) => types.iter().map(String::as_str).collect(),
            None => ACTIVE_ISSUE_STATE_TYPES.iter().copied().collect(),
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

    pub fn get_issue(
        &self,
        id_or_identifier: &str,
        comments_first: u32,
    ) -> Result<Option<Value>, LinearError> {
        let variables = json!({ "id": id_or_identifier, "commentsFirst": comments_first });
        let data = match self.run(ISSUE_DETAIL, variables) {
            Ok(data) => data,
            Err(error) if error.is_root_not_found("issue") => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(issue) = data.get("issue").filter(|v| v.is_object()) else {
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

    pub fn create_comment(&self, issue_id: &str, body: &str) -> Result<Value, LinearError> {
        let data = self.run(
            COMMENT_CREATE,
            json!({ "input": { "issueId": issue_id, "body": body } }),
        )?;
        let result = child(&data, "commentCreate").map_err(|_| LinearError::DidNotAcceptComment)?;
        match result.get("comment").filter(|c| c.is_object()) {
            Some(comment) if pick_one(result, "success") == true => to_comment(comment),
            _ => Err(LinearError::DidNotAcceptComment),
        }
    }

    pub fn update_issue_state(&self, issue_id: &str, state_id: &str) -> Result<(), LinearError> {
        let data = self.run(
            UPDATE_ISSUE_STATE,
            json!({ "id": issue_id, "stateId": state_id }),
        )?;
        let accepted = data
            .get("issueUpdate")
            .is_some_and(|update| pick_one(update, "success") == true);
        if accepted {
            Ok(())
        } else {
            Err(LinearError::DidNotAcceptIssueUpdate)
        }
    }
}

struct PageInfo {
    has_next: bool,
    end: Option<String>,
}

impl PageInfo {
    fn of(page_info: &Value) -> Self {
        Self {
            has_next: page_info.get("hasNextPage").and_then(Value::as_bool) == Some(true),
            end: page_info
                .get("endCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        }
    }
}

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

fn to_comment(node: &Value) -> Result<Value, LinearError> {
    let mut out = node.as_object().cloned().ok_or(LinearError::NoData)?;
    out.insert("user".into(), nullish(node.get("user")));
    out.insert("parent".into(), nullish(node.get("parent")));
    Ok(Value::Object(out))
}

fn to_comment_page(page: &Value) -> Result<Value, LinearError> {
    let nodes = nodes_of(page)?
        .iter()
        .map(to_comment)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "nodes": nodes, "pageInfo": pick_one(page, "pageInfo") }))
}

fn non_empty(values: &[String]) -> Option<&[String]> {
    (!values.is_empty()).then_some(values)
}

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
    match value.get(key) {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

fn nullish(value: Option<&Value>) -> Value {
    match value {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::Null,
    }
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for key in keys {
        if let Some(v) = value.get(*key) {
            out.insert((*key).to_owned(), v.clone());
        }
    }
    Value::Object(out)
}
