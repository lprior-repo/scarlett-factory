//! Supervise the Route Again lane independently from human stage messages.

use axum::http::HeaderMap;
use chrono::{SubsecRound, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{OnceCell, watch};

use super::factory_audit_write::{self, Event};
use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_order_routes::OrderError;
use super::factory_intake_route_again::{
    LOCAL, Resolution, Source, SourceOwnership, Wake, resolve, retains_jira_alias,
};
use super::factory_intake_route_again_arrival::normalize;
use super::factory_intake_route_again_file::{Filing, file};
use super::factory_intake_route_again_queue::{self as queue, DISPATCHER, Receipt};
use super::factory_metrics_storage::SplitWindow;
use super::factory_route_dispatch_supervisor::{self, PumpOutcome};
use super::factory_sandbox_env_read::project_exists;

pub(crate) async fn run(
    pool: &PgPool,
    window: &SplitWindow,
    feed: &Feed,
    wake: &Wake,
    stop: watch::Receiver<bool>,
) -> u64 {
    let owner = OnceCell::new();
    factory_route_dispatch_supervisor::run(&wake.0, stop, || dispatch(pool, window, feed, &owner))
        .await
}

async fn dispatch(
    pool: &PgPool,
    window: &SplitWindow,
    feed: &Feed,
    owner: &OnceCell<String>,
) -> Result<PumpOutcome, OrderError> {
    let mut after = None;
    let cutoff = Utc::now();
    loop {
        let page = queue::ready(pool, after.as_ref(), cutoff).await?;
        if page.is_empty() {
            return Ok(PumpOutcome::Idle(None));
        }
        for receipt in &page {
            if settle(pool, window, feed, owner, receipt).await? {
                return Ok(PumpOutcome::Settled);
            }
        }
        after = page.into_iter().last();
    }
}

async fn settle(
    pool: &PgPool,
    window: &SplitWindow,
    feed: &Feed,
    owner: &OnceCell<String>,
    receipt: &Receipt,
) -> Result<bool, OrderError> {
    // A distinct copy is needed: the canonicalized payload is used to evaluate the rule,
    // while the original storage payload fences the claim against a changed receipt.
    let Ok(arrival) = normalize(receipt.decision.clone()) else {
        return Ok(false);
    };
    let arrival = arrival.value();
    let Some(source) = Source::from_arrival(arrival) else {
        return Ok(false);
    };
    let project = &receipt.project;
    let exists = project_exists(pool, LOCAL, project).await?;
    let resolution = if exists {
        let Some(resolution) = resolve(pool, window, project, arrival).await? else {
            return Ok(false);
        };
        Some(resolution)
    } else {
        None
    };
    let owner = owner
        .get_or_try_init(|| {
            sqlx::query_scalar("SELECT 'factory-dispatcher:' || gen_random_uuid()::text")
                .fetch_one(pool)
        })
        .await?;
    let mut tx = pool.begin().await?;
    // Claims and all card/history writes are database-only and share one transaction.
    // Serialize the source, including when no row exists yet.
    source.lock(&mut tx, project).await?;
    let ownership = if exists {
        source.ownership(&mut tx, project).await?
    } else {
        SourceOwnership::Unlinked
    };
    let origin = match (&ownership, &resolution) {
        (SourceOwnership::Linked, Some(Resolution::Placed(site))) => {
            source
                .canonical_jira_origin(&mut tx, project, site, arrival)
                .await?
        }
        _ => None,
    };
    match ownership {
        SourceOwnership::JiraAlias if !retains_jira_alias(arrival) => return Ok(false),
        SourceOwnership::Linked
            if origin.is_none() && !same_filing(&mut tx, receipt, arrival).await? =>
        {
            return Ok(false);
        }
        SourceOwnership::Unlinked if matches!(&resolution, Some(Resolution::Placed(site)) if !site.cold) =>
        {
            // Leave a controller phase to Factory rather than claiming or reporting success.
            return Ok(false);
        }
        _ => {}
    }
    let now = Utc::now().trunc_subsecs(3);
    if !queue::claim(&mut tx, receipt, owner, now).await? {
        return Ok(false);
    }
    let mut movement = None;
    if let Some(origin) = origin
        && origin.refresh(&mut tx, arrival).await?
    {
        bump_board_version(&mut *tx, LOCAL, project).await?;
    }
    match resolution {
        _ if ownership == SourceOwnership::Linked => {
            queue::resolve_source(&mut tx, project, source.key, now).await?;
        }
        _ if ownership == SourceOwnership::JiraAlias => {}
        None => {}
        Some(Resolution::NotRouted(reason)) => {
            queue::record_history(&mut tx, receipt, arrival, Err(&reason), now).await?;
        }
        Some(Resolution::Placed(site)) => {
            queue::record_history(&mut tx, receipt, arrival, Ok(&site), now).await?;
            let filed = file(
                &mut tx,
                &Filing {
                    org: LOCAL,
                    project,
                    attempt: &receipt.attempt,
                    board: &site.board,
                    route: &site.route,
                    initial: &site.initial,
                    destination: &site.destination,
                    arrival,
                },
                now,
            )
            .await?;
            queue::resolve_source(&mut tx, project, source.key, now).await?;
            movement = Some((site, filed));
        }
    }
    queue::complete(&mut tx, receipt, owner, now).await?;
    tx.commit().await?;
    if let Some((site, filed)) = movement {
        if let Err(error) = bump_board_version(pool, LOCAL, project).await {
            eprintln!("Native Route Again board invalidation failed: {error}");
        }
        if let Some(moved) = filed.moved {
            let event = Event {
                org: LOCAL,
                actor: DISPATCHER,
                project: project.as_str(),
                action: "factory.work_item.stage_moved",
                targets: json!([{"type":"work_item","id":filed.card,"name":arrival["title"]}]),
                metadata: json!({
                    "transitionId":moved.transition, "ingressType":"rule",
                    "cause":"linked_item_materialized", "configVersion":"factory-self-hosted-v1",
                    "from":site.initial, "to":site.destination, "revision":moved.revision,
                }),
            };
            if let Err(error) = factory_audit_write::record_system_once(
                pool,
                event,
                &moved.transition,
                &HeaderMap::new(),
            )
            .await
            {
                eprintln!("Native Route Again transition audit failed: {error}");
            }
        }
    }
    feed.touch(project);
    Ok(true)
}

/// Concurrent repeats of an identical arrival preserve its already filed origin. Require the
/// current revision and phase to still match the successful transition, not just the source key.
async fn same_filing(
    connection: &mut PgConnection,
    receipt: &Receipt,
    arrival: &Value,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT FROM factory_deferred_decisions prior
           JOIN factory_board_items card ON card.org_id = prior.org_id
              AND card.factory_project_id = prior.factory_project_id
              AND card.metadata->>'factoryRuleMaterializationKey' = prior.idempotency_key
           JOIN factory_rule_ingress placement ON placement.org_id = card.org_id
              AND placement.factory_project_id = card.factory_project_id
              AND placement.identity IN (
                 'decision:' || prior.idempotency_key || ':' || card.id::text || ':destination',
                 'decision:' || prior.idempotency_key || ':' || card.id::text || ':initial-entry')
           WHERE prior.org_id = $1 AND prior.factory_project_id = $2 AND prior.status = 'succeeded'
              AND prior.source_key = $3 AND prior.idempotency_key <> $4
              AND starts_with(prior.idempotency_key, 'intake-route-again:')
              AND prior.decision - 'idempotencyKey' = $5::jsonb - 'idempotencyKey'
              AND placement.result->>'status' = 'accepted'
              AND to_jsonb(card.revision) = placement.result->'revision'
              AND card.stages = jsonb_build_array(placement.result->'stage'))",
    )
    .bind(LOCAL)
    .bind(&receipt.project)
    .bind(arrival["sourceKey"].as_str())
    .bind(&receipt.attempt)
    .bind(arrival)
    .fetch_one(connection)
    .await
}
