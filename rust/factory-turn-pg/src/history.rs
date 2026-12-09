//! The durable history a turn reads before it sends: loaded asynchronously
//! ahead of any spawn, as an owned value behind the source `ThreadHistory`
//! contract.

use factory_turn::FactoryError;
use factory_turn::thread_history::ThreadHistory;
use mastra_pg::controller_turn_messages::{TurnScope, load_turn_messages};
use mastra_pg::memory_threads::MemoryThreadError;
use sqlx::PgPool;

use crate::rows::stored_row;

/// A thread's stored rows, loaded once and owned: the `ThreadHistory` a turn
/// draws on inside the blocking lane. Order and ids are exactly what the
/// scoped read returned.
#[derive(Clone, Debug)]
pub struct OwnedThreadHistory {
    rows: Vec<serde_json::Value>,
}

impl OwnedThreadHistory {
    /// The loaded rows, in scoped-read order.
    #[must_use]
    pub fn rows(&self) -> &[serde_json::Value] {
        &self.rows
    }
}

impl ThreadHistory for OwnedThreadHistory {
    fn stored_rows(&self) -> Result<Vec<serde_json::Value>, FactoryError> {
        Ok(self.rows.clone())
    }
}

/// Loads a thread's durable history as stored rows, oldest first. The typed
/// store error is kept; the read is scoped to the thread's current resource
/// and the authorized resource.
pub async fn load_thread_history(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<OwnedThreadHistory, MemoryThreadError> {
    let messages = load_turn_messages(pool, scope).await?;
    Ok(OwnedThreadHistory {
        rows: messages.iter().map(stored_row).collect(),
    })
}