//! Native controller session runtime: the session registry, per-session state, and the
//! org seed that runs when a session is created.

mod live;
mod registry;
mod state;

pub use live::LiveSession;
pub use registry::{SessionError, SessionRegistry, SessionSpec};
pub use state::LiveSessionState;
