use crate::feed::broker::{Broker, BrokerError};
use crate::feed::feed::touch_feed;
use crate::feed::topic::Scope;

use crate::stream::event::{ControllerEvent, may_change_run};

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
