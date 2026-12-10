//! Native Factory dispatcher runtime: claimable-work leases, worker slot accounting, wake
//! coalescing and bounded polling, ported from `rules/dispatcher.js` (`FactoryDecisionDispatcher`).
//!
//! The scheduling brain lives in the tested PostgreSQL primitives (`mastra_pg::factory_dispatch_cycle`
//! and `mastra_pg::factory_dispatch_leases`) and the wake state machine
//! (`mastra_contracts::factory_dispatch_wake::DispatchLoop`). `Dispatcher` is the stateful coordinator
//! that owns the lease identity, the live slot counters and the loop state, so a host can drive one
//! claim/settle cycle at a time and recover expired leases after a kill or restart.

pub mod dispatcher;

pub use dispatcher::{Dispatcher, LEASE_MS};