//! Install the transactional signal-change feed after creating the events table.
use sqlx::PgPool;

use super::changes_status::{self, Feed};

pub(super) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    changes_status::install(pool, Feed::Signal).await
}
