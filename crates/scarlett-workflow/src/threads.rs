//! Which conversation each named thread is in.
//!
//! A step at `full` fidelity carries on the conversation of the last step on
//! its thread. As in Fabro, a failed step or a restart ends the thread's
//! conversation, and the next step on it reads a summary instead.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use execution::InvocationId;

/// A thread's name. A child workflow has its own threads.
pub(crate) type Thread = (Option<InvocationId>, String);

#[derive(Clone)]
pub(crate) struct Conversation {
    /// The last call of the conversation.
    pub key: String,
    pub provider: Option<String>,
    pub model: Option<String>,
}

pub(crate) enum Earlier {
    /// No step has used the thread.
    Unused,
    /// A step did, but its conversation can't be carried on.
    Lost,
    Kept(Conversation),
}

pub(crate) struct Threads {
    /// Whether the run was stopped and continued. Conversations are not
    /// saved, so any thread may have been used before.
    resumed: bool,
    /// A thread that lost its conversation maps to nothing.
    held: Mutex<HashMap<Thread, Option<Conversation>>>,
}

impl Threads {
    pub fn new(resumed: bool) -> Self {
        let held = Mutex::default();
        Self { resumed, held }
    }

    /// Takes the thread's conversation. The thread counts as lost until
    /// [`Threads::keep`], so a step that fails ends it.
    pub fn take(&self, thread: &Thread) -> Earlier {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        match held.insert(thread.clone(), None) {
            Some(Some(conversation)) => Earlier::Kept(conversation),
            Some(None) => Earlier::Lost,
            None if self.resumed => Earlier::Lost,
            None => Earlier::Unused,
        }
    }

    pub fn keep(&self, thread: Thread, conversation: Conversation) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.insert(thread, Some(conversation));
    }
}
