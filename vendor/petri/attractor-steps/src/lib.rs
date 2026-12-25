//! Fabro's step kinds that need no model, shell or sandbox of their own:
//! forks and joins, nested workflows, questions for a person, and waits.
//!
//! The steps that call models or run commands are Scarlett's, in
//! `scarlett-workflow`. They share [`outcome`], [`directive`] and
//! [`fidelity`] with these.

pub mod blobs;
pub mod contract;
pub mod directive;
pub mod fidelity;
pub mod human;
mod outcome;
pub mod parallel;
pub mod stub;
pub mod wait;
pub mod workflow;

pub use blobs::{BlobStore, LocalBlobStore, OutputStore};
pub use human::HumanStep;
pub use outcome::{ExplicitRoutes, Stage, fabro_outcome, reported_outcome};
pub use parallel::{BranchStep, FanInStep, ForkStep};
pub use stub::{Simulate, StubScripts, StubStep, register_stubs};
pub use wait::WaitStep;
pub use workflow::WorkflowStep;
