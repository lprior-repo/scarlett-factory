use std::convert::Infallible;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt, stream};
use sqlx::PgPool;
use uuid::Uuid;

use super::{failure, publish, results};
use crate::flow::store::effect_receipt::{self, Finding, Open};
use crate::run_start::checkout::lookup::{self, Recovery};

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
    let mut finding = lookup::inspect(&open.effect, &open.parent, false, &open.objects).await;
    if finding == Recovery::Finish {
        let Some(authorization) = crate::pg::worker_keys::lock_for_delivery(
            pool, &open.effect.project_id, open.verifier_enrollment,
        ).await? else {
            let body = results::finish(open.key(), failure("not_verified"))?;
            return effect_receipt::conclude(pool, open, Finding::Recorded(&body)).await;
        };
        finding = match tokio::time::timeout(
            Duration::from_secs(210),
            lookup::finish(&open.effect, &open.parent, false, &open.objects),
        ).await {
            Ok(finding) => finding,
            Err(_) => Recovery::Unreachable,
        };
        authorization.commit().await?;
    }
    match finding {
        Recovery::Published => {
            let outcome = publish::committed(&open.effect.revision);
            let body = results::finish(open.key(), outcome)?;
            effect_receipt::conclude(pool, open, Finding::Recorded(&body)).await
        }
        Recovery::Conflict => {
            let outcome = failure("target_occupied");
            let body = results::finish(open.key(), outcome)?;
            effect_receipt::conclude(pool, open, Finding::Recorded(&body)).await
        }
        Recovery::Finish => Ok(()),
        Recovery::Unreachable => effect_receipt::conclude(pool, open, Finding::Unreachable).await,
    }
}
