//! Dispatch wake topic and the local loop's coalescing state. Ported from `dispatch-wake.js` and the
//! `wake`/`#runLoop` handshake in `rules/dispatcher.js`.

pub const DISPATCH_WAKE_TOPIC: &str = "factory.dispatch";
pub const DISPATCH_WAKE_EVENT_TYPE: &str = "factory.dispatch.wake";

/// The payload published to other replicas when claimable work is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchWakeEvent {
    pub event_type: &'static str,
    /// The publishing replica's origin id; receivers drop their own echoes.
    pub origin: String,
}

pub fn publish_dispatch_wake(origin: &str) -> DispatchWakeEvent {
    DispatchWakeEvent {
        event_type: DISPATCH_WAKE_EVENT_TYPE,
        origin: origin.to_owned(),
    }
}

/// `subscribeDispatchWakes`: a wake from another replica, never from this one's own echo.
pub fn should_wake_for(event: &DispatchWakeEvent, own_origin: &str) -> bool {
    event.origin != own_origin
}

/// What a wake asks of the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeAction {
    /// Start a cycle now; the loop was idle and no timer is pending.
    StartCycle,
    /// A cycle is running; it will run once more when it finishes.
    Coalesced,
    /// The dispatcher is not started or is stopping; the wake is dropped.
    Ignored,
}

/// The loop's coalescing state (`#wakeRequested`, `#loop`, `#timer`).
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

    /// Start of a cycle (`#runLoop` clears `#wakeRequested` before `#cycle`): the start wake is consumed.
    pub fn begin_cycle(&mut self) {
        self.wake_requested = false;
    }

    /// `wake()`: a wake during a running cycle makes the loop run once more rather than start a second.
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

    /// Called after each cycle. `true` means another cycle runs immediately (a wake arrived meanwhile).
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
    fn wake_while_idle_starts_a_cycle_and_is_not_lost() {
        let mut dispatch = DispatchLoop::default();
        assert_eq!(dispatch.wake(), WakeAction::Ignored);
        dispatch.start();
        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
        assert_eq!(dispatch.wake(), WakeAction::Coalesced);
        assert_eq!(dispatch.wake(), WakeAction::Coalesced);
        assert!(dispatch.finish_cycle());
        assert!(!dispatch.finish_cycle());
        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
    }

    #[test]
    fn stop_drops_wakes_and_ends_the_loop_after_its_cycle() {
        let mut dispatch = DispatchLoop::default();
        dispatch.start();
        assert_eq!(dispatch.wake(), WakeAction::StartCycle);
        dispatch.stop();
        assert_eq!(dispatch.wake(), WakeAction::Ignored);
        assert!(!dispatch.finish_cycle());
    }
}
