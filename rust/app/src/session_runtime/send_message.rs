//! The `sendMessage` dispatch seam: the one turn call a live session makes.
//!
//! `TurnRunner` is the only thing the session side needs from the harness runtime. The
//! harness's `Runtime::run_turn(thread, resource, prompt) -> Result<Turn, FactoryError>`
//! implements it once the harness stack is on this branch.

use factory_turn::FactoryError;

use super::live::LiveSession;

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

/// Runs one turn of `prompt` on `thread` for `session`'s resource, holding the session's
/// running flag for the turn's duration.
pub async fn send_message<R: TurnRunner>(
    session: &LiveSession,
    runner: &R,
    thread: &str,
    prompt: &str,
) -> Result<TurnReply, FactoryError> {
    session.set_running(true);
    let _running = RunningGuard(session);
    runner.run_turn(thread, session.resource_id(), prompt).await
}

struct RunningGuard<'a>(&'a LiveSession);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.set_running(false);
    }
}
