//! The `RowSink` a turn's stored rows go through: every row parsed and
//! validated against the authorized scope before any write, then one fenced
//! scoped save on the caller's runtime from inside its blocking lane.

use tokio::runtime::Handle;

use factory_turn::FactoryError;
use factory_turn::controller_turn::RowSink;
use mastra_pg::controller_turn_messages::save_turn_messages;
use sqlx::PgPool;
use crate::rows::parse_turn_rows;
use crate::scope::{RunFence, TurnStoreScope};

/// The Postgres `RowSink`: rows are parsed against the scope up front, so a
/// malformed or foreign row fails before the first write, and the save runs
/// on the caller's runtime via `Handle::block_on` — inside the caller's owned
/// `spawn_blocking` lane, never on the reactor.
pub struct PgTurnRowSink {
    handle: Handle,
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
}

impl PgTurnRowSink {
    /// The sink for one thread under one authorized resource. `handle` is the
    /// caller's runtime handle, drawn before the blocking lane spawns; the
    /// lane is the caller's own `spawn_blocking`, which this sink blocks on.
    pub fn new(handle: Handle, pool: PgPool, scope: TurnStoreScope) -> Self {
        Self {
            handle,
            pool,
            scope,
            fence: None,
        }
    }

    /// Claims the save under one run's ownership fence.
    #[must_use]
    pub fn with_fence(mut self, fence: RunFence) -> Self {
        self.fence = Some(fence);
        self
    }

    /// The scope the sink stores under.
    #[must_use]
    pub fn scope(&self) -> &TurnStoreScope {
        &self.scope
    }
}

impl RowSink for PgTurnRowSink {
    fn save(&mut self, rows: &[serde_json::Value]) -> Result<(), FactoryError> {
        let scope = self.scope.turn_scope();
        let messages = parse_turn_rows(scope, rows).map_err(translation)?;
        let fence = self.fence.as_ref().map(RunFence::run_write_fence);
        self.handle
            .block_on(save_turn_messages(&self.pool, scope, &messages, fence))
            .map_err(translation)
    }
}

/// The exact narrow translation: the store error's own message, verbatim, so
/// the `FactoryError` a turn sees is the store's own diagnostic.
fn translation(error: impl std::fmt::Display) -> FactoryError {
    FactoryError::new(error.to_string())
}
