use std::collections::HashSet;

use tokio::runtime::Handle;

use crate::pg::controller_turn_budget::{TurnBudget, reserve_turn_request};
use crate::pg::controller_turn_messages::save_turn_messages_with_updates;
use crate::turn::FactoryError;
use crate::turn::controller_turn::{RequestBudget, RowSink};
use crate::turn_pg::rows::parse_turn_rows;
use crate::turn_pg::scope::{RunFence, TurnStoreScope};
use sqlx::PgPool;

pub struct PgTurnRowSink {
    handle: Handle,
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
    persisted_ids: HashSet<String>,
}

impl PgTurnRowSink {
    pub fn new(handle: Handle, pool: PgPool, scope: TurnStoreScope) -> Self {
        Self {
            handle,
            pool,
            scope,
            fence: None,
            persisted_ids: HashSet::new(),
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
            .block_on(save_turn_messages_with_updates(
                &self.pool,
                scope,
                &messages,
                fence,
                &mut self.persisted_ids,
            ))
            .map_err(translation)
    }

    /// Debits the logical turn's durable budget in the same scope and run
    /// fence as `save`. The figures in `current` only open a budget that does
    /// not exist yet; a resumed turn continues from what storage holds.
    fn reserve_request(
        &mut self,
        logical_turn_id: &str,
        current: RequestBudget,
        request_tokens: usize,
    ) -> Result<Option<RequestBudget>, FactoryError> {
        let opening = TurnBudget {
            remaining_rounds: stored_amount(current.remaining_rounds)?,
            remaining_tokens: stored_amount(current.remaining_tokens)?,
        };
        let fence = self.fence.as_ref().map(RunFence::run_write_fence);
        let remaining = self
            .handle
            .block_on(reserve_turn_request(
                &self.pool,
                self.scope.turn_scope(),
                logical_turn_id,
                opening,
                stored_amount(request_tokens)?,
                fence,
            ))
            .map_err(translation)?;
        remaining
            .map(|budget| {
                Ok(RequestBudget {
                    remaining_rounds: loaded_amount(budget.remaining_rounds)?,
                    remaining_tokens: loaded_amount(budget.remaining_tokens)?,
                })
            })
            .transpose()
    }
}

fn stored_amount(amount: usize) -> Result<i64, FactoryError> {
    i64::try_from(amount)
        .map_err(|_| FactoryError::new("turn budget figure exceeds the storable range"))
}

fn loaded_amount(amount: i64) -> Result<usize, FactoryError> {
    usize::try_from(amount)
        .map_err(|_| FactoryError::new("stored turn budget figure is outside the usable range"))
}

fn translation(error: impl std::fmt::Display) -> FactoryError {
    FactoryError::new(error.to_string())
}
