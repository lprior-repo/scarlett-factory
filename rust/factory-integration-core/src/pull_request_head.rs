//! Port of `integrations/pull-request-head.ts`: records the head a pull or
//! merge request was observed at, so a review verdict given on an earlier head
//! can be shown as outdated.
//!
//! A write lands only when its event is newer than the one the card recorded,
//! and an event without a timestamp is dropped. Each attempt reads the card and
//! writes against the same revision; a revision conflict retries the read.

use serde_json::{Value, json};

use crate::Failure;
use crate::pull_request_contract::{
    CardView, nullish, pull_request_source_number, pull_request_sources, working_pull_request,
};

/// The user the rule dispatcher writes as.
pub const RULE_DISPATCHER_USER_ID: &str = "factory-rule-dispatcher";

/// Read-modify-write attempts before a persistent conflict is given up.
pub const MAX_ATTEMPTS: usize = 3;

/// A work item as the head recorder reads it: its revision, its metadata and
/// its `workItem` record (whose `sources` list the ownership check reads).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkItemCard {
    pub org_id: String,
    pub id: String,
    pub revision: i64,
    pub metadata: Value,
    pub work_item: Value,
}

/// The write the recorder sends, shaped as the storage's update request.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkItemUpdate {
    pub org_id: String,
    pub id: String,
    pub expected_revision: i64,
    pub patch: Value,
}

impl WorkItemUpdate {
    /// The request object, with the fixed rule-dispatcher user.
    pub fn to_json(&self) -> Value {
        json!({
            "orgId": self.org_id,
            "id": self.id,
            "userId": RULE_DISPATCHER_USER_ID,
            "expectedRevision": self.expected_revision,
            "patch": self.patch,
        })
    }
}

/// Why a work-item update failed. Only a revision conflict is retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// `WorkItemUpdateConflictError`: the card moved past the expected revision.
    Conflict,
    /// Any other storage failure; it propagates to the caller.
    Other(Failure),
}

/// The work-item storage the recorder needs. `get` returns `None` for a card
/// that does not exist.
pub trait WorkItemStore {
    fn get(&self, org_id: &str, id: &str) -> Result<Option<WorkItemCard>, Failure>;
    fn update(&self, update: &WorkItemUpdate) -> Result<(), UpdateError>;
}

/// The webhook event being recorded. `head_at` is `None` when the event carries
/// no timestamp; `owned_pull_request_number` restricts the write to the card's
/// current pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadInput<'a> {
    pub org_id: &'a str,
    pub id: &'a str,
    pub head_sha: &'a str,
    pub head_at: Option<i64>,
    pub delivery_id: Option<&'a str>,
    pub owned_pull_request_number: Option<i64>,
}

/// Whether the card's current pull request is `owned`. The recorded pointer
/// decides when it is a number; otherwise the card's working pull request
/// decides, unless the card lists no pull request at all.
fn owned_by_card(card: &WorkItemCard, owned: i64) -> bool {
    let view = CardView {
        metadata: &card.metadata,
        work_item: &card.work_item,
    };
    match card
        .metadata
        .get("openPullRequestNumber")
        .and_then(Value::as_f64)
    {
        Some(recorded) => recorded == owned as f64,
        None if pull_request_sources(&view).is_empty() => true,
        None => {
            working_pull_request(&view, None).and_then(pull_request_source_number) == Some(owned)
        }
    }
}

/// The delivery id to record: the card's own when the head sha is unchanged,
/// otherwise the event's, and `null` when neither has one.
fn recorded_delivery_id(card: &WorkItemCard, input: &HeadInput<'_>) -> Value {
    let same_head = card
        .metadata
        .get("pullRequestHeadSha")
        .and_then(Value::as_str)
        == Some(input.head_sha);
    if same_head {
        nullish(card.metadata.get("pullRequestHeadDeliveryId"))
            .cloned()
            .unwrap_or(Value::Null)
    } else {
        input.delivery_id.map_or(Value::Null, |id| json!(id))
    }
}

/// Record the head of a pull or merge request on its work item.
///
/// Returns without writing when the event has no timestamp, the card is
/// missing, the event is not for the card's current pull request, or the card
/// already records a head at or after this event's time.
pub fn record_pull_request_head(
    store: &dyn WorkItemStore,
    input: &HeadInput<'_>,
) -> Result<(), Failure> {
    let Some(head_at) = input.head_at else {
        return Ok(());
    };
    for _ in 0..MAX_ATTEMPTS {
        let Some(card) = store.get(input.org_id, input.id)? else {
            return Ok(());
        };
        if input
            .owned_pull_request_number
            .is_some_and(|owned| !owned_by_card(&card, owned))
        {
            return Ok(());
        }
        let recorded_at = card
            .metadata
            .get("pullRequestHeadAt")
            .and_then(Value::as_f64);
        if recorded_at.is_some_and(|recorded| recorded >= head_at as f64) {
            return Ok(());
        }
        let update = WorkItemUpdate {
            org_id: card.org_id.clone(),
            id: card.id.clone(),
            expected_revision: card.revision,
            patch: json!({
                "metadata": {
                    "pullRequestHeadSha": input.head_sha,
                    "pullRequestHeadAt": head_at,
                    "pullRequestHeadDeliveryId": recorded_delivery_id(&card, input),
                }
            }),
        };
        match store.update(&update) {
            Ok(()) => return Ok(()),
            Err(UpdateError::Conflict) => continue,
            Err(UpdateError::Other(error)) => return Err(error),
        }
    }
    Ok(())
}
