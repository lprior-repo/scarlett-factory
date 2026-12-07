//! Native Rust port of Scarlett's Factory session workspace: workdir derivation,
//! grouped repository-access planning, environment resolution, and the environment
//! state signal the agent is shown.
//!
//! Ported from `@mastra/factory` `dist`: `sandbox/workdir.js`,
//! `environment/repository-access.js`, `environment/session-environment.js`,
//! `session/environment-repositories.js`, `session/environment-state-processor.js`.

pub mod environment;
pub mod environment_repositories;
pub mod path;
pub mod repository_access;
pub mod rows;
pub mod state;
pub mod workdir;
