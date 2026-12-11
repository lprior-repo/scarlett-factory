//! Native port of the Mastra agent turn loop for the Scarlett harness.
//!
//! Slice 1 covers one turn on a thread with no prior history: a text answer, a
//! function call parked for approval, and a provider error after retries.

pub mod env;
<<<<<<< HEAD
pub mod kickoff;
pub mod messages;
pub mod provider;
pub mod request;
pub mod rig;
pub mod run;

mod stream;
pub mod usage;

pub use env::{Env, SystemEnv};
pub use kickoff::StartedTurn;
pub use provider::{Provider, ProviderResponse};
pub use rig::RigResponses;
=======
pub mod messages;
pub mod provider;
pub mod request;
pub mod run;
pub mod sse;
pub mod stream;
pub mod usage;

pub use env::{Env, SystemEnv};
pub use provider::{Provider, ProviderResponse};
>>>>>>> origin/main
pub use run::{RunGuard, RunLifecycle, Runtime, Turn};
