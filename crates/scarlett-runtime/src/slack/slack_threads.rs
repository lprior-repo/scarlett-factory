use serde_json::{Map, Value};

use crate::slack::connect::StoreError;
use crate::slack::event::MUTED_KEY;

#[derive(Debug, Clone, PartialEq)]
pub struct InternalThread {
    pub id: String,
    pub metadata: Map<String, Value>,
}

pub trait ThreadMemory {
    fn patch_metadata(&self, id: &str, metadata: Map<String, Value>) -> Result<(), StoreError>;
}

pub trait Reactions {
    fn add_reaction(&self, message_id: &str, name: &str) -> Result<(), StoreError>;
}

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
    let _reaction_outcome = reactions.add_reaction(message_id, name);
    Ok(())
}
