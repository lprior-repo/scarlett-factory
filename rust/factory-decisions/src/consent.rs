//! Retry, approve and dismiss for stored decisions (`work-items/decision-actions.js`).

use chrono::{DateTime, Utc};

use crate::applicability::{BoardSemantics, SiblingDecision, WorkItemView, overtaken_decision_ids};
use crate::decision::{
    DecisionRecord, UnknownFailureCode, decision_retryable, factory_decision_type,
    skill_decision_role,
};

/// The org and factory a decision belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
}

/// Decision storage. Each method is scoped to one factory and returns `None` when the decision is
/// missing, belongs to another factory, or is not in the state the method needs.
pub trait DecisionStore {
    fn get(&self, scope: &Scope, decision_id: &str) -> Result<Option<DecisionRecord>, String>;
    /// Re-queues a failed decision as `pending`.
    fn retry(
        &self,
        scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DecisionRecord>, String>;
    /// Releases a `proposed` decision and arms the item's autonomy in the same transaction.
    fn approve(
        &self,
        scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
        user_id: &str,
    ) -> Result<Option<DecisionRecord>, String>;
    /// Drops a `proposed` decision.
    fn dismiss(
        &self,
        scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DecisionRecord>, String>;
}

/// Reads the work items and sibling decisions the overtaken rule needs.
pub trait WorkItemSource {
    fn list_by_ids(&self, scope: &Scope, ids: &[String]) -> Result<Vec<WorkItemView>, String>;
    fn list_decisions_for_evaluations(
        &self,
        scope: &Scope,
        evaluation_ids: &[String],
    ) -> Result<Vec<SiblingDecision>, String>;
}

/// Consent audit events (`audit.record`).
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

/// Why a retry or resolve was refused. Carries the JS `code` and `message`.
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

#[derive(Clone, Debug, PartialEq)]
pub enum ConsentOutcome {
    Ok(Box<DecisionRecord>),
    Refused(Refusal),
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

/// `retryFactoryDecision`: re-queue a failed run unless its failure cannot be fixed by a rerun or the
/// card has left the phase the run was decided for.
pub fn retry_factory_decision(
    store: &impl DecisionStore,
    items: &impl WorkItemSource,
    boards: &impl BoardSemantics,
    scope: &Scope,
    decision_id: &str,
    now: DateTime<Utc>,
) -> Result<ConsentOutcome, ConsentError> {
    let Some(current) = store.get(scope, decision_id).map_err(ConsentError::Store)? else {
        return Ok(ConsentOutcome::Refused(Refusal::NotRetryable));
    };
    if !decision_retryable(&current, false)? {
        return Ok(ConsentOutcome::Refused(Refusal::NotRetryable));
    }
    if is_overtaken(items, boards, scope, &current)? {
        return Ok(ConsentOutcome::Refused(Refusal::Overtaken));
    }
    match store
        .retry(scope, decision_id, now)
        .map_err(ConsentError::Store)?
    {
        Some(decision) => Ok(ConsentOutcome::Ok(Box::new(decision))),
        None => Ok(ConsentOutcome::Refused(Refusal::NotRetryable)),
    }
}

fn is_overtaken(
    items: &impl WorkItemSource,
    boards: &impl BoardSemantics,
    scope: &Scope,
    record: &DecisionRecord,
) -> Result<bool, ConsentError> {
    let Some(work_item_id) = record.work_item_id.clone() else {
        return Ok(false);
    };
    if skill_decision_role(&record.decision).is_none() {
        return Ok(false);
    }
    let found = items
        .list_by_ids(scope, &[work_item_id])
        .map_err(ConsentError::Store)?;
    let siblings = items
        .list_decisions_for_evaluations(scope, std::slice::from_ref(&record.evaluation_id))
        .map_err(ConsentError::Store)?;
    let records = std::slice::from_ref(record);
    Ok(!overtaken_decision_ids(boards, &found, &siblings, records).is_empty())
}

/// `resolveFactoryProposal`: release (approve) or drop (dismiss) an open proposal as `user_id`. The
/// caller records the returned audit event through [`AuditSink`].
pub fn resolve_factory_proposal(
    store: &impl DecisionStore,
    audit: &impl AuditSink,
    scope: &Scope,
    user_id: &str,
    decision_id: &str,
    action: ProposalAction,
    now: DateTime<Utc>,
) -> Result<ConsentOutcome, ConsentError> {
    let decision = match action {
        ProposalAction::Approve => store.approve(scope, decision_id, now, user_id),
        ProposalAction::Dismiss => store.dismiss(scope, decision_id, now),
    }
    .map_err(ConsentError::Store)?;
    let Some(decision) = decision else {
        return Ok(ConsentOutcome::Refused(Refusal::NotProposed));
    };
    let event = audit_event(action, scope, &decision);
    audit.record(event).map_err(ConsentError::Store)?;
    Ok(ConsentOutcome::Ok(Box::new(decision)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalAction {
    Approve,
    Dismiss,
}

fn audit_event(action: ProposalAction, scope: &Scope, decision: &DecisionRecord) -> AuditEvent {
    let (action, target) = match (action, &decision.work_item_id) {
        (ProposalAction::Approve, Some(id)) => ("factory.run.approved", ("work_item", id.clone())),
        (ProposalAction::Approve, None) => (
            "factory.run.approved",
            ("rule_decision", decision.id.clone()),
        ),
        (ProposalAction::Dismiss, Some(id)) => ("factory.run.dismissed", ("work_item", id.clone())),
        (ProposalAction::Dismiss, None) => (
            "factory.run.dismissed",
            ("rule_decision", decision.id.clone()),
        ),
    };
    AuditEvent {
        action,
        factory_project_id: scope.factory_project_id.clone(),
        targets: vec![AuditTarget {
            kind: target.0,
            id: target.1,
        }],
        decision_id: decision.id.clone(),
        effect: factory_decision_type(&decision.decision),
    }
}
