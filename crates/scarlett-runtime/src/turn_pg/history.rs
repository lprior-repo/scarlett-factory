use crate::pg::controller_turn_messages::{TurnScope, load_turn_messages};
use crate::pg::memory_threads::MemoryThreadError;
use crate::turn::FactoryError;
use crate::turn::thread_history::ThreadHistory;
use sqlx::PgPool;

use crate::turn_pg::rows::stored_row;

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
    fn prompt_messages(&self) -> Result<Vec<serde_json::Value>, FactoryError> {
        crate::turn::thread_history::recent_chat(&self.rows, 64 * 1024)
    }
    fn stored_rows(&self) -> Result<Vec<serde_json::Value>, FactoryError> {
        Ok(self.rows.clone())
    }
}

/// Bounded prompt projection. Full transcript reads keep using load_thread_history.
pub async fn load_prompt_history(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<OwnedThreadHistory, MemoryThreadError> {
    let messages =
        crate::pg::controller_turn_messages::load_recent_turn_messages(pool, scope, Some(128))
            .await?;
    Ok(OwnedThreadHistory {
        rows: messages.iter().map(stored_row).collect(),
    })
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
