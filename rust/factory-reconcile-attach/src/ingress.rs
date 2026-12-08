//! `issueToIngress(issueRef, issue)` as the Jira rules receive it, as JSON. The typed mapping is
//! `factory_jira::issue_to_ingress`; this module reads the reconciler's `Value` issue into it and
//! writes the result back in the JS key order.

use factory_jira::issue_ingress::{IngressIssue, ListedIssue, issue_to_ingress};
use serde_json::{Map, Value, json};

fn text(issue: &Value, key: &str) -> Option<String> {
    issue.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn listed(issue: &Value) -> ListedIssue {
    let labels = issue.get("labels").and_then(Value::as_array).map(|labels| {
        labels
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    });
    ListedIssue {
        identifier: text(issue, "identifier").unwrap_or_default(),
        title: text(issue, "title").unwrap_or_default(),
        url: text(issue, "url").unwrap_or_default(),
        state: text(issue, "state"),
        state_type: text(issue, "stateType"),
        priority: text(issue, "priority"),
        assignee: text(issue, "assignee"),
        author: text(issue, "author"),
        source: text(issue, "source"),
        labels,
        created_at: text(issue, "createdAt").unwrap_or_default(),
        updated_at: text(issue, "updatedAt").unwrap_or_default(),
    }
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn to_value(ingress: IngressIssue) -> Value {
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(ingress.id));
    out.insert("identifier".to_owned(), json!(ingress.identifier));
    out.insert("title".to_owned(), json!(ingress.title));
    out.insert("url".to_owned(), json!(ingress.url));
    out.insert("state".to_owned(), json!(ingress.state));
    out.insert("stateType".to_owned(), json!(ingress.state_type));
    out.insert("priorityLabel".to_owned(), json!(ingress.priority_label));
    out.insert("assignee".to_owned(), optional(ingress.assignee));
    out.insert("author".to_owned(), optional(ingress.author));
    out.insert("project".to_owned(), optional(ingress.project));
    out.insert("site".to_owned(), optional(ingress.site));
    out.insert("labels".to_owned(), json!(ingress.labels));
    out.insert("createdAt".to_owned(), json!(ingress.created_at));
    out.insert("updatedAt".to_owned(), json!(ingress.updated_at));
    Value::Object(out)
}

/// `issueToIngress(issueRef, issue)` for a reconciler `Value` issue.
pub fn ingress_value(issue_ref: &str, issue: &Value) -> Value {
    to_value(issue_to_ingress(issue_ref, &listed(issue)))
}
