use factory_turn::FactoryError;
use factory_turn::thread_history::ThreadHistory;
use mastra_pg::controller_turn_messages::{TurnScope, load_turn_messages};
use mastra_pg::memory_threads::MemoryThreadError;
use sqlx::PgPool;

use crate::rows::stored_row;

#[derive(Debug)]
pub struct OwnedThreadHistory {
    rows: Vec<serde_json::Value>,
}

impl OwnedThreadHistory {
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

pub async fn load_thread_history(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<OwnedThreadHistory, MemoryThreadError> {
    let messages = load_turn_messages(pool, scope).await?;
    Ok(OwnedThreadHistory {
        rows: messages.iter().map(stored_row).collect(),
    })
}
