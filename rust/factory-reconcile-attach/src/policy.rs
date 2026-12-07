//! The Jira decisions `createIssueReconciler` asks for: which card is terminal, the issue it fetches,
//! the metadata an open issue writes, and the rules ingest a closed issue goes through.

use std::sync::Arc;

use async_trait::async_trait;
use factory_reconcile::card::Card;
use factory_reconcile::issue_reconciler::{DISPATCHER_USER_ID, ReconcilePolicy};
use factory_reconcile::kept_cards::Project;
use serde_json::{Map, Value, json};

use crate::host::{RuleIngest, TerminalPhase};
use crate::ingress::ingress_value;

/// The Jira reconciliation policy. Attach sweeps take no targets, so `matches` is never asked.
pub struct JiraPolicy<T, R> {
    terminal: T,
    rules: Arc<R>,
}

impl<T, R> JiraPolicy<T, R> {
    pub fn new(terminal: T, rules: Arc<R>) -> Self {
        Self { terminal, rules }
    }
}

/// The external id of an issue-backed card, `item.externalSource?.externalId`.
fn external_id(card: &Card) -> Option<Value> {
    card.external_source
        .as_ref()?
        .get("externalId")
        .filter(|id| !id.is_null())
        .cloned()
}

/// Copies `key` when the issue has it, keeping an explicit `null`; an absent key stays absent, as
/// `undefined` does in the JS object.
fn copy(out: &mut Map<String, Value>, issue: &Value, key: &str) {
    if let Some(value) = issue.get(key) {
        out.insert(key.to_owned(), value.clone());
    }
}

/// `value ?? []`, for the array fields the JS defaults.
fn or_empty_array(issue: &Value, key: &str) -> Value {
    match issue.get(key) {
        None | Some(Value::Null) => json!([]),
        Some(value) => value.clone(),
    }
}

/// The metadata an open issue writes, in the JS key order.
pub fn metadata_for(card: &Card, issue: &Value) -> Map<String, Value> {
    let state_type = issue.get("stateType").and_then(Value::as_str);
    let auto_start = matches!(state_type, Some("unstarted" | "started"));
    let issue_ref = card
        .external_source_str("externalId")
        .map(|id| json!(id))
        .or_else(|| issue.get("id").cloned())
        .unwrap_or(Value::Null);
    let mut out = Map::new();
    copy(&mut out, issue, "identifier");
    out.insert("issueRef".to_owned(), issue_ref);
    out.insert("autoStartCandidate".to_owned(), json!(auto_start));
    copy(&mut out, issue, "state");
    copy(&mut out, issue, "stateType");
    copy(&mut out, issue, "priority");
    if let Some(source) = issue.get("source") {
        out.insert("project".to_owned(), source.clone());
    }
    copy(&mut out, issue, "assignee");
    out.insert("assignees".to_owned(), or_empty_array(issue, "assignees"));
    copy(&mut out, issue, "author");
    if let Some(author) = issue.get("author") {
        out.insert("creator".to_owned(), author.clone());
    }
    out.insert("labels".to_owned(), or_empty_array(issue, "labels"));
    copy(&mut out, issue, "createdAt");
    copy(&mut out, issue, "updatedAt");
    out
}

#[async_trait]
impl<T: TerminalPhase, R: RuleIngest> ReconcilePolicy for JiraPolicy<T, R> {
    fn matches(&self, _card: &Card, _target: &Value) -> Result<bool, String> {
        Err("attach sweeps take no targets".to_owned())
    }

    fn issue_id(&self, card: &Card) -> Result<Option<Value>, String> {
        Ok(external_id(card))
    }

    fn is_terminal(&self, card: &Card) -> Result<bool, String> {
        self.terminal.is_terminal(card)
    }

    fn handles_closed(&self) -> bool {
        true
    }

    async fn on_closed(
        &self,
        card: &Card,
        issue: &Value,
        project: &Project,
        _resolved: &Value,
    ) -> Result<Map<String, Value>, String> {
        let issue_ref = external_id(card)
            .or_else(|| issue.get("id").cloned())
            .unwrap_or(Value::Null);
        let issue_ref = issue_ref
            .as_str()
            .map_or_else(|| issue_ref.to_string(), str::to_owned);
        let input = json!({
            "orgId": project.org_id,
            "userId": DISPATCHER_USER_ID,
            "factoryProjectId": project.id,
            "issues": [ingress_value(&issue_ref, issue)],
        });
        self.rules.ingest(&input).await?;
        Ok(Map::new())
    }

    async fn metadata(
        &self,
        card: &Card,
        issue: &Value,
        _resolved: &Value,
    ) -> Result<Map<String, Value>, String> {
        Ok(metadata_for(card, issue))
    }
}
