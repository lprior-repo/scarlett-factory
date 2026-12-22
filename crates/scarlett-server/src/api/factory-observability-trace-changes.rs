//! Install the transactional root-change feed on a reconciled local schema.
use sqlx::PgPool;

use super::changes_status::{self, Feed};

pub(crate) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    changes_status::install(pool, Feed::Trace).await
}
