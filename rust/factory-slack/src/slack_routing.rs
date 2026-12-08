//! Routing decisions of `createHandlers` in `integrations/slack/slack.js`:
//! which inbound Slack message is ignored, muted, refused by the gate, or
//! dispatched. Lookup and gate are closures so the caller owns the I/O and
//! the order (lookup, then gate) is still fixed here.

use crate::event::{MUTED_KEY, mute_command};
use crate::slack_threads::InternalThread;

/// The inbound message fields routing reads.
#[derive(Debug, Clone, Copy)]
pub struct Inbound<'a> {
    pub text: &'a str,
    pub raw_text: Option<&'a str>,
    pub is_mention: bool,
    pub typing_status: bool,
}

/// What the gate (`gateDispatch`) decided. A `Stop` means it already posted a
/// prompt or refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateOutcome {
    Pass,
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// Nothing is posted and nothing is written.
    Ignore,
    /// Patch the thread's mute flag and react to the command message.
    SetMuted {
        internal: InternalThread,
        muted: bool,
    },
    /// The internal thread could not be resolved; the error is posted.
    PreDispatchError,
    /// The gate refused the sender; its prompt is already posted.
    GateStopped,
    /// Run the default handler. `ack` sends the typing status first.
    /// `mark_new_channel` is set for a mention or DM that starts a thread
    /// (not subscribed yet).
    Dispatch { ack: bool, mark_new_channel: bool },
}

/// `/^aside\b/i` without the `u` flag: `i` folds only ASCII letters, and `\b` uses
/// the ASCII word set `[A-Za-z0-9_]`, so any other byte (a non-ASCII letter or a
/// no-break space) after `aside` is a boundary. Works on bytes: the prefix and the
/// next byte are ASCII-checked, so a non-ASCII byte is never mistaken for a letter.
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

/// `onSubscribedMessage`. The lookup runs once, after the `aside` check, and
/// never when the message is an aside.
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

/// `onMention`: a mute or unmute command is not answered here.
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

/// `onDirectMessage` (the new-session chat handler, with no command check).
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
