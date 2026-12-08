//! Cross-replica board-change notices (`board-changes.js`). One topic carries
//! every project; a replica skips its own echo because it already handled
//! the change.

use serde_json::json;

use crate::broker::{Broker, BrokerError, Subscription};
use crate::event::Event;
use crate::topic::{BOARD_CHANGED_EVENT, BOARD_CHANGES_TOPIC, Scope};

/// The console line the original logs when a board change fails to publish.
pub const PUBLISH_WARNING: &str = "[Factory] Failed to publish a board change";

/// `publishBoardChange`. `origin` is the publishing replica's id.
pub fn publish_board_change(
    broker: &dyn Broker,
    origin: &str,
    scope: &Scope,
) -> Result<(), BrokerError> {
    broker.publish(
        BOARD_CHANGES_TOPIC,
        Event {
            event_type: BOARD_CHANGED_EVENT.to_owned(),
            run_id: Some(origin.to_owned()),
            data: Some(json!({
                "orgId": scope.org_id,
                "factoryProjectId": scope.factory_project_id,
            })),
        },
    )
}

/// Board changes made on other replicas. Dropping it unsubscribes.
pub struct BoardChangeSubscription {
    subscription: Subscription,
    origin: String,
}

/// `subscribeBoardChanges` from the latest point, skipping this replica's own.
pub fn subscribe_board_changes(
    broker: &dyn Broker,
    origin: &str,
) -> Result<BoardChangeSubscription, BrokerError> {
    Ok(BoardChangeSubscription {
        subscription: broker.subscribe(BOARD_CHANGES_TOPIC)?,
        origin: origin.to_owned(),
    })
}

impl BoardChangeSubscription {
    /// The scopes changed on other replicas since the last drain, in publish
    /// order. An event whose data lacks a string `orgId` or `factoryProjectId`
    /// is dropped silently, as in the original.
    pub fn drain(&self) -> Vec<Scope> {
        self.subscription
            .drain()
            .iter()
            .filter(|event| event.run_id.as_deref() != Some(self.origin.as_str()))
            .filter_map(scope_of)
            .collect()
    }
}

fn scope_of(event: &Event) -> Option<Scope> {
    let data = event.data.as_ref()?.as_object()?;
    Some(Scope {
        org_id: data.get("orgId")?.as_str()?.to_owned(),
        factory_project_id: data.get("factoryProjectId")?.as_str()?.to_owned(),
    })
}
