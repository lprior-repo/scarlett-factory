//! The Postgres storage adapter for a controller turn: `RowSink` writes and
//! `ThreadHistory` reads over `mastra_pg`'s scoped turn messages.
//!
//! The owning caller passes its runtime `Handle`; the synchronous
//! [`PgTurnRowSink`] blocks on it from inside the caller's owned
//! `spawn_blocking` lane, never on the reactor. Durable history loads
//! asynchronously ahead of the spawn via [`load_thread_history`] into an
//! owned [`OwnedThreadHistory`]. Rows are parsed and validated against the
//! authorized scope before any write; loaded rows keep their immutable ids,
//! their order and their exact stored content.

pub mod history;
pub mod rows;
pub mod scope;
pub mod sink;

pub use history::{OwnedThreadHistory, load_thread_history};
pub use rows::{TurnRowError, js_to_json, parse_turn_rows, stored_row};
pub use scope::{RunFence, TurnStoreScope};
pub use sink::PgTurnRowSink;