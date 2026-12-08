//! Native Rust port of the in-process live-session lifecycle of `@mastra/factory`
//! `dist`: the organization seed of a session (`session/org-seed.js`), the registry
//! of materialized sessions and their parked/running state (`session/live-sessions.js`),
//! and the memoized session sandbox with its setup gates (`sandbox/session-sandbox.js`).
//!
//! Thread attach decisions of `@mastra/core` `AgentController.createSession` (`session_attach`),
//! the session state store (`session_state`) and the idle session unloader (`session_unloader`).
//!
//! Not ported here (host-owned, see `rust/MAP.md`): the AgentController create/delete
//! calls, the async retirement coordinator, and feed touching.
//!
//! Sandbox provider start/stop/destroy/reset ordering and hooks: `sandbox_lifecycle`.

pub mod live_runs;
pub mod live_session_controller;
pub mod live_sessions;
pub mod org_seed;
pub mod project_routes;
pub mod sandbox_lifecycle;
pub mod session_access;
pub mod session_access_paths;
pub mod session_attach;
pub mod session_conversation;
pub mod session_manage_permission;
pub mod session_retirement;
pub mod session_route_tenant;
pub mod session_sandbox;
pub mod session_sandbox_recreate;
pub mod session_sandbox_start;
pub mod session_setup;
pub mod session_state;
pub mod session_teardown;
pub mod session_unloader;
