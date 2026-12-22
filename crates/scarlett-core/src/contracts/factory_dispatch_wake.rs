pub const DISPATCH_WAKE_TOPIC: &str = "factory.dispatch";
pub const DISPATCH_WAKE_EVENT_TYPE: &str = "factory.dispatch.wake";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchWakeEvent {
    pub event_type: &'static str,
    pub origin: String,
}

pub fn publish_dispatch_wake(origin: &str) -> DispatchWakeEvent {
    DispatchWakeEvent {
        event_type: DISPATCH_WAKE_EVENT_TYPE,
        origin: origin.to_owned(),
    }
}

pub fn should_wake_for(event: &DispatchWakeEvent, own_origin: &str) -> bool {
    event.origin != own_origin
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeAction {
    StartCycle,
    Coalesced,
    Ignored,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispatchLoop {
    started: bool,
    stopping: bool,
    running: bool,
    wake_requested: bool,
}

impl DispatchLoop {
    pub fn start(&mut self) {
        self.started = true;
        self.stopping = false;
    }

    pub fn stop(&mut self) {
        self.stopping = true;
        self.started = false;
    }

    pub fn begin_cycle(&mut self) {
        self.wake_requested = false;
    }

    pub fn wake(&mut self) -> WakeAction {
        if !self.started || self.stopping {
            return WakeAction::Ignored;
        }
        self.wake_requested = true;
        if self.running {
            return WakeAction::Coalesced;
        }
        self.running = true;
        WakeAction::StartCycle
    }

    pub fn finish_cycle(&mut self) -> bool {
        let again = self.wake_requested && !self.stopping;
        self.wake_requested = false;
        if !again {
            self.running = false;
        }
        again
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_echo_is_skipped_and_peers_wake_the_loop() {
        let mine = publish_dispatch_wake("replica-a");
        assert_eq!(mine.event_type, DISPATCH_WAKE_EVENT_TYPE);
        assert!(!should_wake_for(&mine, "replica-a"));
        assert!(should_wake_for(
            &publish_dispatch_wake("replica-b"),
            "replica-a"
        ));
    }

    #[test]
    fn idle_wake_starts_exactly_one_cycle() {
        let mut dispatch = DispatchLoop::default();
        assert_eq!(dispatch.wake(), WakeAction::Ignored);

        dispatch.start();
        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
        dispatch.begin_cycle();
        assert!(!dispatch.finish_cycle());

        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
        dispatch.begin_cycle();
        assert!(!dispatch.finish_cycle());
    }

    #[test]
    fn coalesced_burst_during_a_cycle_requests_exactly_one_followup() {
        let mut dispatch = DispatchLoop::default();
        dispatch.start();
        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
        dispatch.begin_cycle();

        assert_eq!(dispatch.wake(), WakeAction::Coalesced);
        assert_eq!(dispatch.wake(), WakeAction::Coalesced);
        assert_eq!(dispatch.wake(), WakeAction::Coalesced);
        assert!(dispatch.finish_cycle());

        dispatch.begin_cycle();
        assert!(!dispatch.finish_cycle());
    }

    #[test]
    fn stop_does_not_schedule_an_extra_cycle_after_the_running_cycle() {
        let mut dispatch = DispatchLoop::default();
        dispatch.start();
        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
        dispatch.begin_cycle();

        dispatch.stop();
        assert_eq!(dispatch.wake(), WakeAction::Ignored);
        assert!(!dispatch.finish_cycle());
        assert_eq!(dispatch.wake(), WakeAction::Ignored);
        assert!(!dispatch.finish_cycle());
    }
}
