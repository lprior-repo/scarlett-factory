use serde_json::json;

use crate::feed::broker::{Broker, BrokerError, Subscription};
use crate::feed::event::Event;
use crate::feed::topic::{BOARD_CHANGED_EVENT, BOARD_CHANGES_TOPIC, Scope};

pub const PUBLISH_WARNING: &str = "[Factory] Failed to publish a board change";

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

pub struct BoardChangeSubscription {
    subscription: Subscription,
    origin: String,
}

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
