use chrono::{DateTime, Utc};

use crate::decisions::applicability::{
    SiblingDecision, WorkItemView, };
use crate::decisions::decision::{
    DecisionRecord, UnknownFailureCode, };

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
}

pub trait DecisionStore {
    fn get(&self, scope: &Scope, decision_id: &str) -> Result<Option<DecisionRecord>, String>;
    fn retry(
        &self,
        scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DecisionRecord>, String>;
    fn approve(
        &self,
        scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
        user_id: &str,
    ) -> Result<Option<DecisionRecord>, String>;
    fn dismiss(
        &self,
        scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DecisionRecord>, String>;
}

pub trait WorkItemSource {
    fn list_by_ids(&self, scope: &Scope, ids: &[String]) -> Result<Vec<WorkItemView>, String>;
    fn list_decisions_for_evaluations(
        &self,
        scope: &Scope,
        evaluation_ids: &[String],
    ) -> Result<Vec<SiblingDecision>, String>;
}

pub trait AuditSink {
    fn record(&self, event: AuditEvent) -> Result<(), String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditTarget {
    pub kind: &'static str,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEvent {
    pub action: &'static str,
    pub factory_project_id: String,
    pub targets: Vec<AuditTarget>,
    pub decision_id: String,
    pub effect: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotRetryable,
    Overtaken,
    NotProposed,
}

impl Refusal {
    pub const fn code(self) -> &'static str {
        match self {
            Self::NotRetryable | Self::Overtaken => "decision_not_retryable",
            Self::NotProposed => "decision_not_proposed",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::NotRetryable => {
                "The decision is not a retryable failure, no longer exists, or belongs to another Factory."
            }
            Self::Overtaken => {
                "The work item has moved on from the phase this run was decided for; it cannot be retried."
            }
            Self::NotProposed => {
                "The decision is not an open proposal, no longer exists, or belongs to another Factory."
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConsentError {
    Store(String),
    UnknownFailureCode(UnknownFailureCode),
}

impl From<UnknownFailureCode> for ConsentError {
    fn from(error: UnknownFailureCode) -> Self {
        Self::UnknownFailureCode(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalAction {
    Approve,
    Dismiss,
}
