//! Thread mute state (`setThreadMuted` in `integrations/slack/slack.js`).
//! The Mastra memory store and the Slack reaction call are I/O, so they sit
//! behind the narrow traits below; the metadata merge and reaction choice are
//! the pure logic ported here.

use serde_json::{Map, Value};

use crate::connect::StoreError;
use crate::event::MUTED_KEY;

/// The Mastra thread row the mute reads and patches: `id` and `metadata` only.
#[derive(Debug, Clone, PartialEq)]
pub struct InternalThread {
    pub id: String,
    pub metadata: Map<String, Value>,
}

/// `memory.patchThread` on the Mastra `memory` store.
pub trait ThreadMemory {
    fn patch_metadata(&self, id: &str, metadata: Map<String, Value>) -> Result<(), StoreError>;
}

/// `thread.adapter.addReaction` on the Slack message that carried the command.
pub trait Reactions {
    fn add_reaction(&self, message_id: &str, name: &str) -> Result<(), StoreError>;
}

/// Writes `factory_muted` (stringified) into the thread metadata, keeping the
/// other keys, then reacts to the command message. A failed reaction is
/// logged by the original and never fails the mute.
pub fn set_thread_muted<M: ThreadMemory, R: Reactions>(
    memory: &M,
    reactions: &R,
    internal: &InternalThread,
    message_id: &str,
    muted: bool,
) -> Result<(), StoreError> {
    let mut metadata = internal.metadata.clone();
    metadata.insert(MUTED_KEY.to_owned(), Value::String(muted.to_string()));
    memory.patch_metadata(&internal.id, metadata)?;
    let name = if muted { "mute" } else { "loud_sound" };
    // The original wraps this in try/catch and only warns; the mute stands.
    let _reaction_outcome = reactions.add_reaction(message_id, name);
    Ok(())
}
