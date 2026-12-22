use serde_json::{Value, json};

use crate::integration_core::Failure;
use crate::integration_core::pull_request_contract::{
    CardView, nullish, pull_request_source_number, pull_request_sources, working_pull_request,
};

pub const RULE_DISPATCHER_USER_ID: &str = "factory-rule-dispatcher";

pub const MAX_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct WorkItemCard {
    pub org_id: String,
    pub id: String,
    pub revision: i64,
    pub metadata: Value,
    pub work_item: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkItemUpdate {
    pub org_id: String,
    pub id: String,
    pub expected_revision: i64,
    pub patch: Value,
}

impl WorkItemUpdate {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Conflict,
    Other(Failure),
}

pub trait WorkItemStore {
    fn get(&self, org_id: &str, id: &str) -> Result<Option<WorkItemCard>, Failure>;
    fn update(&self, update: &WorkItemUpdate) -> Result<(), UpdateError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadInput<'a> {
    pub org_id: &'a str,
    pub id: &'a str,
    pub head_sha: &'a str,
    pub head_at: Option<i64>,
    pub delivery_id: Option<&'a str>,
    pub owned_pull_request_number: Option<i64>,
}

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

pub fn head_update(card: &WorkItemCard, input: &HeadInput<'_>) -> Option<WorkItemUpdate> {
    let head_at = input.head_at?;
    if input
        .owned_pull_request_number
        .is_some_and(|owned| !owned_by_card(card, owned))
    {
        return None;
    }
    let recorded_at = card
        .metadata
        .get("pullRequestHeadAt")
        .and_then(Value::as_f64);
    if recorded_at.is_some_and(|recorded| recorded >= head_at as f64) {
        return None;
    }
    Some(WorkItemUpdate {
        org_id: card.org_id.clone(),
        id: card.id.clone(),
        expected_revision: card.revision,
        patch: json!({
            "metadata": {
                "pullRequestHeadSha": input.head_sha,
                "pullRequestHeadAt": head_at,
                "pullRequestHeadDeliveryId": recorded_delivery_id(card, input),
            }
        }),
    })
}

pub fn record_pull_request_head(
    store: &dyn WorkItemStore,
    input: &HeadInput<'_>,
) -> Result<(), Failure> {
    if input.head_at.is_none() {
        return Ok(());
    }
    for _ in 0..MAX_ATTEMPTS {
        let Some(card) = store.get(input.org_id, input.id)? else {
            return Ok(());
        };
        let Some(update) = head_update(&card, input) else {
            return Ok(());
        };
        match store.update(&update) {
            Ok(()) => return Ok(()),
            Err(UpdateError::Conflict) => continue,
            Err(UpdateError::Other(error)) => return Err(error),
        }
    }
    Ok(())
}
