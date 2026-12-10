//! Native Rust port of Scarlett's Factory sandbox seams (`@mastra/factory` `dist`):
//! the local host sandbox spec (`sandbox/local-factory-sandbox.js`), the pure
//! sandbox-gone and error-bounding rules of `sandbox/session-retirement.js`, and
//! the release/reclaim/detached teardown of `integrations/github/sandbox-release.js`.
//!
//! The retirement coordinator (locks, teardown, memo eviction, provider calls) is not
//! ported; see `rust/MAP.md`.

pub mod local_command;
pub mod local_sandbox;
pub mod retirement;
pub mod sandbox_release;
