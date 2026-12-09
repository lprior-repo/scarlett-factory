use tokio::runtime::Handle;

use crate::rows::parse_turn_rows;
use crate::scope::{RunFence, TurnStoreScope};
use factory_turn::FactoryError;
use factory_turn::controller_turn::RowSink;
use mastra_pg::controller_turn_messages::save_turn_messages;
use sqlx::PgPool;

pub struct PgTurnRowSink {
    handle: Handle,
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
}

impl PgTurnRowSink {
    pub fn new(handle: Handle, pool: PgPool, scope: TurnStoreScope) -> Self {
        Self {
            handle,
            pool,
            scope,
            fence: None,
        }
    }

    #[must_use]
    pub fn with_fence(mut self, fence: RunFence) -> Self {
        self.fence = Some(fence);
        self
    }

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

fn translation(error: impl std::fmt::Display) -> FactoryError {
    FactoryError::new(error.to_string())
}
