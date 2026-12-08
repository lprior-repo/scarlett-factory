//! The storage the transition service commits through: work items, ingress results, and
//! the commit itself (`commitTransition`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::consent::Autonomy;
use super::evaluation::Evaluation;
use super::rejection::Rejection;

/// A work item as the transition rules read and the commit writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItem {
    pub id: String,
    /// The board the card is on; `None` for a legacy card (`boardForWorkItem` falls back to `work`).
    pub board: Option<String>,
    pub stages: Vec<String>,
    pub revision: u64,
    pub title: String,
    pub external_source: Value,
    pub parent_work_item_id: Value,
    pub work_item: Value,
    pub metadata: Value,
    pub accepted_at: Value,
    pub autonomy_armed_at: Value,
    pub triage_type: Value,
    pub stage_history: Value,
}

impl WorkItem {
    /// The board the card is on (`boardForWorkItem`).
    pub fn board_id(&self) -> &str {
        self.board.as_deref().unwrap_or("work")
    }

    /// The card's external URL, when it has one and it is not empty.
    pub fn url(&self) -> Option<&str> {
        self.external_source
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
    }
}

/// A transition's result as the caller reads it (`TransitionResult`).
#[derive(Debug, Clone, PartialEq)]
pub enum TransitionResult {
    Accepted {
        transition_id: String,
        item_id: String,
        revision: u64,
        stage: String,
        decisions: Vec<Value>,
    },
    Rejected(Rejection),
}

impl TransitionResult {
    /// The result as the transition API returns it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Accepted {
                transition_id,
                item_id,
                revision,
                stage,
                decisions,
            } => json!({
                "status": "accepted",
                "transitionId": transition_id,
                "itemId": item_id,
                "revision": revision,
                "stage": stage,
                "decisions": decisions,
            }),
            Self::Rejected(r) => json!({
                "status": "rejected",
                "transitionId": r.transition_id,
                "itemId": r.item_id,
                "code": r.code,
                "reason": r.reason,
            }),
        }
    }
}

/// One `commitTransition` call (`#commit`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitInput {
    pub autonomy: Option<Autonomy>,
    pub consented_by: Option<String>,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub expected_revision: u64,
    pub destination_stage: String,
    /// Set only when the move crosses to another board.
    pub destination_board: Option<String>,
    pub actor_id: String,
    pub ingress_identity: String,
    pub transition_id: String,
    pub causal_chain: Vec<Value>,
    pub evaluation: Evaluation,
}

impl CommitInput {
    /// The call as the store receives it; absent optional fields are left out.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        if let Some(autonomy) = self.autonomy {
            let name = match autonomy {
                Autonomy::Arm => "arm",
                Autonomy::Disarm => "disarm",
            };
            out.insert("autonomy".to_owned(), json!(name));
        }
        if let Some(consented_by) = &self.consented_by {
            out.insert("consentedBy".to_owned(), json!(consented_by));
        }
        out.insert("orgId".to_owned(), json!(self.org_id));
        out.insert(
            "factoryProjectId".to_owned(),
            json!(self.factory_project_id),
        );
        out.insert("workItemId".to_owned(), json!(self.work_item_id));
        out.insert("expectedRevision".to_owned(), json!(self.expected_revision));
        out.insert("destinationStage".to_owned(), json!(self.destination_stage));
        if let Some(board) = &self.destination_board {
            out.insert("destinationBoard".to_owned(), json!(board));
        }
        out.insert("actorId".to_owned(), json!(self.actor_id));
        out.insert(
            "ingress".to_owned(),
            json!({ "identity": self.ingress_identity, "transitionId": self.transition_id }),
        );
        out.insert("causalChain".to_owned(), json!(self.causal_chain));
        out.insert("evaluation".to_owned(), self.evaluation.to_json());
        Value::Object(out)
    }
}

/// The deferred-decision statuses that make a card busy (`#cardBusy`'s `listDeferredDecisions`).
pub const BUSY_DEFERRED_STATUSES: [&str; 3] = ["pending", "retry", "leased"];

/// The scope of a busy check: the card's deferred decisions in one tenant project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyQuery<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub statuses: &'static [&'static str],
    pub work_item_id: &'a str,
}

/// What a commit answered (`commitTransition`'s `status`): the stored result, or why none exists.
#[derive(Debug, Clone, PartialEq)]
pub enum CommitOutcome {
    Committed(TransitionResult),
    Missing,
}

/// The storage a transition commits through. Every lookup is scoped by org (and project,
/// where the JS storage call is).
pub trait TransitionStore {
    /// The stored result for an ingress identity in a project, if a commit already answered it.
    fn result_by_ingress(
        &self,
        org_id: &str,
        factory_project_id: &str,
        identity: &str,
    ) -> Option<TransitionResult>;
    /// The work item with this id in an org, if it exists.
    fn get(&self, org_id: &str, work_item_id: &str) -> Option<WorkItem>;
    /// Commits a transition. `Missing` when the work item does not exist. A revision that moved
    /// past `expected_revision` commits as a `stale` rejection, which the service reconciles.
    fn commit(&self, input: CommitInput) -> CommitOutcome;
    /// Whether the card's run is busy: a run-bearing decision matching `query` is deferred, or a
    /// run is in flight.
    fn card_busy(&self, query: &BusyQuery<'_>) -> bool;
}
