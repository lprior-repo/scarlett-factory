//! Async kickoff: a turn starts on its own thread and the caller gets its run id before it
//! completes, as the dist's `sendMessage` returns a handle while the turn streams events.

use std::thread::{self, JoinHandle};

use factory_turn::FactoryError;

use crate::{Env, Provider, RunLifecycle, Runtime, Turn};

/// A turn running in the background.
pub struct StartedTurn {
    run_id: String,
    handle: JoinHandle<Result<Turn, FactoryError>>,
}

impl StartedTurn {
    /// The run id, known before the turn completes.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Waits for the turn and returns what it emitted and stored.
    pub fn finish(self) -> Result<Turn, FactoryError> {
        self.handle
            .join()
            .unwrap_or_else(|_| Err(FactoryError::new("turn thread panicked")))
    }
}

impl<P, E, L> Runtime<P, E, L>
where
    P: Provider + Send + 'static,
    E: Env + Send + 'static,
    L: RunLifecycle + Send + 'static,
{
    /// Starts a turn and returns before it completes. The run id is minted here, so the caller
    /// has it at once; the turn itself runs on a background thread.
    pub fn start_turn(self, thread: String, resource: String, prompt: String) -> StartedTurn {
        let run_id = self.env.new_id();
        let id = run_id.clone();
        let handle = thread::spawn(move || self.run_turn_as(&id, &thread, &resource, &prompt));
        StartedTurn { run_id, handle }
    }
}
