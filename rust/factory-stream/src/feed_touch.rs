//! The feed touch a session stream event triggers (`live-sessions.js`):
//! events in the run-may-change set touch the session's project feed so open
//! boards refetch. A failed publish is returned, never raised, so the stream
//! keeps going (the original logs `TOUCH_WARNING` and carries on).

use factory_feed::broker::{Broker, BrokerError};
use factory_feed::feed::touch_feed;
use factory_feed::topic::Scope;

use crate::event::{ControllerEvent, may_change_run};

/// Publishes the project feed touch when `event` may change a run. Returns
/// whether a touch was published.
pub fn touch_for_event(
    broker: &dyn Broker,
    scope: &Scope,
    event: &ControllerEvent,
) -> Result<bool, BrokerError> {
    if !may_change_run(event) {
        return Ok(false);
    }
    touch_feed(broker, scope)?;
    Ok(true)
}
