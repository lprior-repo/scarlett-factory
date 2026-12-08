//! Native controller session runtime: the session registry, per-session state, and the
//! org seed that runs when a session is created.

mod harness_runner;
mod display_state;
pub mod model_resolution;
mod live;
mod prompt_context;
mod registry;
mod send_message;
mod start_controller;
mod start_hook;
mod state;
mod workspace;

pub use harness_runner::{HarnessRuntime, harness_runtime};
pub use live::LiveSession;
pub use display_state::DisplayState;
pub use prompt_context::StartupPrompt;
#[cfg(test)]
pub(crate) use registry::test_registry;
pub use registry::{SessionError, SessionRegistry, SessionSpec};
pub use send_message::{TurnRunner, send_message};
pub use start_controller::{PgThreadMetadata, start_session_sandbox};
pub use state::LiveSessionState;
