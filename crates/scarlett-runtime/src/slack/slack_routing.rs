use crate::slack::event::{MUTED_KEY, mute_command};
use crate::slack::slack_threads::InternalThread;

#[derive(Debug, Clone, Copy)]
pub struct Inbound<'a> {
    pub text: &'a str,
    pub raw_text: Option<&'a str>,
    pub is_mention: bool,
    pub typing_status: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOutcome {
    Pass,
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Ignore,
    SetMuted {
        internal: InternalThread,
        muted: bool,
    },
    PreDispatchError,
    GateStopped,
    Dispatch {
        ack: bool,
        mark_new_channel: bool,
    },
}

fn is_aside(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 5
        && bytes[..5].eq_ignore_ascii_case(b"aside")
        && !bytes
            .get(5)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn is_muted(internal: &InternalThread) -> bool {
    internal
        .metadata
        .get(MUTED_KEY)
        .and_then(|value| value.as_str())
        == Some("true")
}

pub fn route_subscribed(
    inbound: Inbound<'_>,
    lookup: impl FnOnce() -> Option<InternalThread>,
    gate: impl FnOnce() -> GateOutcome,
) -> Route {
    if is_aside(inbound.text) {
        return Route::Ignore;
    }
    let Some(internal) = lookup() else {
        return Route::PreDispatchError;
    };
    if !inbound.is_mention && is_muted(&internal) {
        return Route::Ignore;
    }
    if gate() == GateOutcome::Stop {
        return Route::GateStopped;
    }
    if inbound.is_mention
        && let Some(command) = mute_command(inbound.text, inbound.raw_text)
    {
        return Route::SetMuted {
            internal,
            muted: command == "mute",
        };
    }
    Route::Dispatch {
        ack: inbound.typing_status,
        mark_new_channel: false,
    }
}

pub fn route_mention(
    inbound: Inbound<'_>,
    subscribed: bool,
    gate: impl FnOnce() -> GateOutcome,
) -> Route {
    if mute_command(inbound.text, inbound.raw_text).is_some() {
        return Route::Ignore;
    }
    dispatch_new(inbound, subscribed, gate)
}

pub fn route_direct_message(
    inbound: Inbound<'_>,
    subscribed: bool,
    gate: impl FnOnce() -> GateOutcome,
) -> Route {
    dispatch_new(inbound, subscribed, gate)
}

fn dispatch_new(
    inbound: Inbound<'_>,
    subscribed: bool,
    gate: impl FnOnce() -> GateOutcome,
) -> Route {
    if gate() == GateOutcome::Stop {
        return Route::GateStopped;
    }
    Route::Dispatch {
        ack: inbound.typing_status,
        mark_new_channel: !subscribed,
    }
}
