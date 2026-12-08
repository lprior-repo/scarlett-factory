//! The `sendMessage` dispatch seam: the one turn call a live session makes.
//!
//! `TurnRunner` is the only thing the session side needs from the harness runtime. The
//! harness's `Runtime::run_turn(thread, resource, prompt) -> Result<Turn, FactoryError>`
//! implements it once the harness stack is on this branch.

use factory_turn::FactoryError;

/// The reply to one turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnReply {
    pub text: String,
}

/// Runs one turn of `prompt` on `thread` for `resource`.
pub trait TurnRunner: Sync {
    fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        prompt: &str,
    ) -> impl Future<Output = Result<TurnReply, FactoryError>> + Send;
}
