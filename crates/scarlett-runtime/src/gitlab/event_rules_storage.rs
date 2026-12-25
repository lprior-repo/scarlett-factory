use std::fmt::Display;

use serde_json::{Value, };


pub enum RuleCommit {
    Committed,
    Replayed,
    Missing,
    Retry,
}

pub trait RuleStorage: Sync {
    type Error: Display + Send;

    fn commit_rule_evaluation(
        &self,
        request: Value,
    ) -> impl Future<Output = Result<RuleCommit, Self::Error>> + Send;

    fn sync_card(&self, request: Value) -> impl Future<Output = Result<(), Self::Error>> + Send;

    fn get(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<Value>, Self::Error>> + Send;

    fn list_deferred_decisions(
        &self,
        org_id: &str,
        factory_project_id: &str,
        filter: Value,
    ) -> impl Future<Output = Result<Vec<Value>, Self::Error>> + Send;

    fn is_revision_conflict(&self, error: &Self::Error) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Unchanged,
    Committed,
    Replayed,
    Ignored,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Committed => "committed",
            Self::Replayed => "replayed",
            Self::Ignored => "ignored",
        }
    }
}

pub struct ObservedChange<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub item: &'a Value,
    pub ingress_id: &'a str,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub metadata: Value,
    pub observed_at: String,
    pub actor: &'a Value,
    pub clock: &'a str,
}
