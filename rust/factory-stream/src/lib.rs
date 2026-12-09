//! Port of the agent-controller session stream as Factory consumes it:
//! the SSE framing the Mastra client reads (`@mastra/client-js`), the session
//! events (`@mastra/core` agent-controller), the per-run transcript and usage
//! the original derives from them (`session/run-audit.js`,
//! `session/live-sessions.js`), tenant-scoped live-only delivery, and the
//! reconnect rule of the Code SDK client. Capture method and the not-ported
//! list: rust/MAP.md ("factory-stream").

pub mod event;
pub mod fanout;
pub mod feed_touch;
pub mod first_capture;
pub mod hub;
pub mod reconnect;
pub mod run_audit;
pub mod run_audit_session;
pub mod run_ledger;
pub mod session_sse;
pub mod session_work;
pub mod sse;
pub mod transcript;
