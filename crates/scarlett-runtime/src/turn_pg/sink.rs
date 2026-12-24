use std::collections::HashSet;

use crate::pg::controller_turn_budget::{TurnBudget, TurnBudgetError, reserve_turn_request};
use crate::pg::controller_turn_messages::{
    TurnScope, TurnStoreError, save_turn_messages_with_updates, stage_turn_messages,
};
use crate::pg::memory_threads::MemoryThreadError;
use crate::turn::FactoryError;
use crate::turn::controller_turn::{AsyncRowSink, RequestBudget, TurnFuture};
use crate::turn_pg::rows::parse_turn_rows;
use crate::turn_pg::scope::{RunFence, TurnStoreScope};
use sqlx::{PgPool, Postgres, Transaction};

pub struct PgTurnRowSink {
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
    persisted_ids: HashSet<String>,
}

impl PgTurnRowSink {
    pub fn new(pool: PgPool, scope: TurnStoreScope) -> Self {
        Self {
            pool,
            scope,
            fence: None,
            persisted_ids: HashSet::new(),
        }
    }

    pub async fn stage_initial(
        pool: &PgPool,
        scope: TurnScope<'_>,
        row: &serde_json::Value,
    ) -> Result<Transaction<'static, Postgres>, FactoryError> {
        let messages = parse_turn_rows(scope, std::slice::from_ref(row)).map_err(translation)?;
        stage_turn_messages(pool, scope, &messages, None, &HashSet::new())
            .await
            .map(|(transaction, _)| transaction)
            .map_err(translation)
    }

    pub async fn stage_terminal(
        &self,
        rows: &[serde_json::Value],
    ) -> Result<Transaction<'static, Postgres>, FactoryError> {
        let scope = self.scope.turn_scope();
        let messages = parse_turn_rows(scope, rows).map_err(translation)?;
        let fence = self.fence.as_ref().map(RunFence::run_write_fence);
        stage_turn_messages(&self.pool, scope, &messages, fence, &self.persisted_ids)
            .await
            .map(|(tx, _)| tx)
            .map_err(translation)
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

impl AsyncRowSink for PgTurnRowSink {
    fn save<'a>(
        &'a mut self,
        rows: &'a [serde_json::Value],
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            let scope = self.scope.turn_scope();
            let messages = parse_turn_rows(scope, rows).map_err(translation)?;
            let fence = self.fence.as_ref().map(RunFence::run_write_fence);
            save_turn_messages_with_updates(
                &self.pool,
                scope,
                &messages,
                fence,
                &mut self.persisted_ids,
            )
            .await
            .map_err(|error| match error {
                TurnStoreError::Thread(MemoryThreadError::Database(error)) => {
                    FactoryError::database(&error)
                }
                error => translation(error),
            })
        })
    }

    /// Debits the logical turn's durable budget in the same scope and run
    /// fence as `save`. The figures in `current` only open a budget that does
    /// not exist yet; a resumed turn continues from what storage holds.
    fn reserve_request<'a>(
        &'a mut self,
        logical_turn_id: &'a str,
        current: RequestBudget,
        request_tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        Box::pin(async move {
            let opening = TurnBudget {
                remaining_rounds: stored_amount(current.remaining_rounds)?,
                remaining_tokens: stored_amount(current.remaining_tokens)?,
            };
            let fence = self.fence.as_ref().map(RunFence::run_write_fence);
            let remaining = reserve_turn_request(
                &self.pool,
                self.scope.turn_scope(),
                logical_turn_id,
                opening,
                stored_amount(request_tokens)?,
                fence,
            )
            .await
            .map_err(|error| match error {
                TurnBudgetError::Database(error) => FactoryError::database(&error),
                error => translation(error),
            })?;
            remaining
                .map(|budget| {
                    Ok(RequestBudget {
                        remaining_rounds: loaded_amount(budget.remaining_rounds)?,
                        remaining_tokens: loaded_amount(budget.remaining_tokens)?,
                    })
                })
                .transpose()
        })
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
