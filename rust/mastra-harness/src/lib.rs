//! Native port of the Mastra agent turn loop for the Scarlett harness.
//!
//! Slice 1 covers one turn on a Tokio task with no prior history: a text answer, a
//! function call parked for approval, and a provider error after retries.

pub mod env;
pub mod kickoff;
pub mod messages;
pub mod prompt;
pub mod provider;
pub mod request;
pub mod resume;
pub mod rig;
pub mod run;
mod suspend_tools;
mod sync_cell;

mod stream;
pub mod usage;

pub use env::{Env, SystemEnv};
pub use kickoff::StartedTurn;
pub use provider::{Provider, ProviderResponse};
pub use run::{EventSink, NoSink, RunGuard, RunLifecycle, Runtime, Turn};
