use factory_feed::broker::{Broker, BrokerError};
use factory_feed::feed::touch_feed;
use factory_feed::topic::Scope;

use crate::event::{ControllerEvent, may_change_run};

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
