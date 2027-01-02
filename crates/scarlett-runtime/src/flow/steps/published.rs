use std::convert::Infallible;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt, stream};
use sqlx::PgPool;
use uuid::Uuid;

use super::{publish, results};
use crate::flow::store::effect_receipt::{self, Finding, Open};
use crate::run_start::checkout::lookup::{self, Seen};

const LOOKUPS: usize = 8;
const BATCH: i64 = 64;

pub async fn resolve(pool: &PgPool, run: Option<Uuid>, version: i32) -> Result<(), sqlx::Error> {
    let open = effect_receipt::open(pool, run, version, BATCH).await?;
    stream::iter(open)
        .map(|open| async move { settle(pool, &open).await })
        .buffer_unordered(LOOKUPS)
        .try_collect()
        .await
}

pub async fn watch(pool: PgPool, version: i32, poll: Duration) -> Infallible {
    loop {
        if let Err(error) = resolve(&pool, None, version).await {
            tracing::warn!(%error, "published effect lookup failed");
        }
        tokio::time::sleep(poll).await;
    }
}

async fn settle(pool: &PgPool, open: &Open) -> Result<(), sqlx::Error> {
    match lookup::find(&open.effect).await {
        Seen::Published => {
            let outcome = publish::committed(&open.effect.revision);
            let body = results::finish(open.key(), outcome)?;
            effect_receipt::conclude(pool, open, Finding::Committed(&body)).await
        }
        Seen::Unproven => effect_receipt::conclude(pool, open, Finding::Unproven).await,
        Seen::Unreachable => effect_receipt::conclude(pool, open, Finding::Unreachable).await,
    }
}
