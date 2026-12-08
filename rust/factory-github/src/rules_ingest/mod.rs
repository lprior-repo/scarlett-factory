//! Port of `GithubRules.#ingestProject`'s evaluate-and-commit loop in
//! `integrations/github/rules.js`, for an `issues` edit (`issueEdited`).
//!
//! The loop builds the commit request from the delivery's context and the rule verdict,
//! commits it, and on a revision race reloads the linked card and evaluates again. The storage
//! backend is the consumer's and implements [`RuleStorage`]; no GitHub call happens here.

use std::fmt::{self, Display};
use std::future::Future;

use serde_json::{Value, json};

pub mod context;

use context::IssueContext;

/// The attempts before a revision race is reported, matching `MAX_STALE_RULE_ATTEMPTS`.
pub const MAX_STALE_ATTEMPTS: usize = 3;

/// The card a delivery is linked to: its id and the revision the evaluation expects.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedCard {
    pub id: String,
    pub revision: i64,
}

/// What a rule commit reported (`committed.status` in the JS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleCommit {
    Committed,
    Replayed,
    Missing,
    /// The card's revision moved; reload it and evaluate again.
    Stale,
}

/// The result of an ingest, named as the JS returns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Committed,
    Replayed,
    Missing,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::Replayed => "replayed",
            Self::Missing => "missing",
        }
    }
}

/// The storage operations the loop calls. The request is the JS object, as JSON.
pub trait RuleStorage: Sync {
    type Error: Display + Send;

    fn commit_rule_evaluation(
        &self,
        request: Value,
    ) -> impl Future<Output = Result<RuleCommit, Self::Error>> + Send;

    /// The card's current state, or `None` when it no longer exists.
    fn get(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<LinkedCard>, Self::Error>> + Send;
}

/// The rule engine's verdict for the delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict<'a> {
    Accepted,
    Rejected { code: &'a str, reason: &'a str },
}

#[derive(Debug)]
pub enum IngestError<E> {
    Store(E),
    /// Every attempt lost a revision race (`kept losing revision races` in the JS).
    RevisionRaces {
        ingress: String,
    },
}

impl<E: Display> Display for IngestError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::RevisionRaces { ingress } => write!(
                f,
                "Factory GitHub rule evaluation for {ingress} kept losing revision races."
            ),
        }
    }
}

/// The activity signal for an accepted edit on a linked card, or none. The JS suppresses it
/// when the actor is factory-authored, so a factory edit never wakes its own session.
fn activity_decisions(context: &IssueContext, linked: Option<&LinkedCard>) -> Vec<Value> {
    if linked.is_none() || context.actor.factory_authored {
        return Vec::new();
    }
    vec![json!({
        "type": "signalActivity",
        "idempotencyKey": format!("{}:activity", context.ingress_identity),
        "event": "work_item.edited",
        "reference": context.reference,
        "url": context.url,
        "author": context.author,
        "authorTrusted": context.actor.trusted,
    })]
}

/// The `commitRuleEvaluation` request, in the shape the JS sends.
pub fn build_commit_request(
    org_id: &str,
    factory_project_id: &str,
    context: &IssueContext,
    verdict: Verdict<'_>,
    linked: Option<&LinkedCard>,
    now: &str,
) -> Value {
    let (outcome, decisions) = match verdict {
        Verdict::Accepted => (
            json!({ "status": "accepted" }),
            activity_decisions(context, linked),
        ),
        Verdict::Rejected { code, reason } => (
            json!({ "status": "rejected", "code": code, "reason": reason }),
            Vec::new(),
        ),
    };
    json!({
        "orgId": org_id,
        "factoryProjectId": factory_project_id,
        "workItemId": linked.map_or(Value::Null, |card| json!(card.id)),
        "ingress": { "identity": context.ingress_identity },
        "expectedRevision": linked.map_or(Value::Null, |card| json!(card.revision)),
        "actor": context.actor.to_json(),
        "outcome": outcome,
        "decisions": decisions,
        "causalChain": [],
        "now": now,
    })
}

/// Evaluates and commits one `issues` edit, reloading the linked card on a revision race.
pub async fn ingest_issue_edited<S: RuleStorage>(
    store: &S,
    org_id: &str,
    factory_project_id: &str,
    context: &IssueContext,
    verdict: Verdict<'_>,
    linked: Option<LinkedCard>,
    now: &str,
) -> Result<Status, IngestError<S::Error>> {
    let mut linked = linked;
    let mut attempt = 1;
    loop {
        let request = build_commit_request(
            org_id,
            factory_project_id,
            context,
            verdict,
            linked.as_ref(),
            now,
        );
        let commit = store
            .commit_rule_evaluation(request)
            .await
            .map_err(IngestError::Store)?;
        match commit {
            RuleCommit::Committed => return Ok(Status::Committed),
            RuleCommit::Replayed => return Ok(Status::Replayed),
            RuleCommit::Missing => return Ok(Status::Missing),
            RuleCommit::Stale => {
                if attempt >= MAX_STALE_ATTEMPTS {
                    return Err(IngestError::RevisionRaces {
                        ingress: context.ingress_identity.clone(),
                    });
                }
                attempt += 1;
                // The JS reloads only a linked card; a card that vanished is `missing`.
                if let Some(card) = &linked {
                    let Some(fresh) = store
                        .get(org_id, &card.id)
                        .await
                        .map_err(IngestError::Store)?
                    else {
                        return Ok(Status::Missing);
                    };
                    linked = Some(fresh);
                }
            }
        }
    }
}
