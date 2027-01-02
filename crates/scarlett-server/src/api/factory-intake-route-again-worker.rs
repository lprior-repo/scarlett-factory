use axum::http::HeaderMap;
use chrono::{SubsecRound, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::factory_audit_write::{self, Event};
use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_order_routes::OrderError;
use super::factory_intake_route_again::{
    LOCAL, Placement, Resolution, Source, SourceOwnership, resolve,
};
use super::factory_intake_route_again_arrival::normalize;
use super::factory_intake_route_again_file::{Filed, Filing, file};
use super::factory_intake_route_again_queue::{self as queue, DISPATCHER, Receipt};
use super::factory_sandbox_env_read::project_exists;

#[derive(Default)]
pub(super) struct RouteScan {
    cutoff: Option<chrono::DateTime<Utc>>,
    after: Option<queue::Cursor>,
}

pub(super) async fn step(pool: &PgPool, feed: &Feed, scan: &mut RouteScan) -> Result<u64, String> {
    let cutoff = *scan.cutoff.get_or_insert_with(Utc::now);
    let page = queue::ready(pool, scan.after.as_ref(), cutoff)
        .await
        .map_err(|error| error.to_string())?;
    if page.is_empty() {
        scan.after = None;
        scan.cutoff = None;
        return Ok(0);
    }
    for receipt in page {
        let settled = settle(pool, feed, &receipt)
            .await
            .map_err(|error| error.to_string())?;
        scan.after = Some(queue::cursor(receipt));
        if settled {
            return Ok(1);
        }
    }
    Ok(0)
}

async fn settle(pool: &PgPool, feed: &Feed, receipt: &Receipt) -> Result<bool, OrderError> {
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
        let Some(resolution) = resolve(pool, project, arrival).await? else {
            return Ok(false);
        };
        Some(resolution)
    } else {
        None
    };
    commit_resolution(pool, feed, receipt, arrival, source, exists, resolution).await
}

async fn commit_resolution(
    pool: &PgPool,
    feed: &Feed,
    receipt: &Receipt,
    arrival: &Value,
    source: Source,
    exists: bool,
    resolution: Option<Resolution>,
) -> Result<bool, OrderError> {
    let project = &receipt.project;
    let mut tx = pool.begin().await?;
    source.lock(&mut tx, LOCAL, project).await?;
    let ownership = if exists {
        source.ownership(&mut tx, LOCAL, project).await?
    } else {
        SourceOwnership::Unlinked
    };
    match ownership {
        SourceOwnership::Linked if !same_filing(&mut tx, receipt, arrival).await? => {
            return Ok(false);
        }
        SourceOwnership::Unlinked if matches!(&resolution, Some(Resolution::Placed(site)) if !site.cold) =>
        {
            return Ok(false);
        }
        _ => {}
    }
    let now = Utc::now().trunc_subsecs(3);
    let Some(claim) = queue::claim(&mut tx, receipt, now).await? else {
        return Ok(false);
    };
    let movement = apply_resolution(
        &mut tx, receipt, arrival, source, project, ownership, resolution, now,
    )
    .await?;
    queue::complete(&mut tx, receipt, &claim, now).await?;
    tx.commit().await?;
    if let Some((site, filed)) = movement {
        if let Err(error) = bump_board_version(pool, LOCAL, project).await {
            tracing::error!("Native Route Again board invalidation failed: {error}");
        }
        audit_movement(pool, LOCAL, project, arrival, &site, filed).await;
    }
    feed.touch(project);
    Ok(true)
}

async fn apply_resolution(
    tx: &mut PgConnection,
    receipt: &Receipt,
    arrival: &Value,
    source: Source,
    project: &str,
    ownership: SourceOwnership,
    resolution: Option<Resolution>,
    now: DateTime<Utc>,
) -> Result<Option<(Placement, Filed)>, OrderError> {
    match resolution {
        _ if ownership == SourceOwnership::Linked => {
            queue::resolve_source(tx, LOCAL, project, source.key, now).await?;
            Ok(None)
        }
        None => Ok(None),
        Some(Resolution::NotRouted(reason)) => {
            queue::record_history(tx, receipt, arrival, Err(&reason), now).await?;
            Ok(None)
        }
        Some(Resolution::Placed(site)) => {
            queue::record_history(tx, receipt, arrival, Ok(&site), now).await?;
            let filed = file(
                tx,
                &Filing {
                    org: LOCAL,
                    project,
                    attempt: &receipt.attempt,
                    board: &site.board,
                    route: &site.route,
                    initial: &site.initial,
                    destination: &site.destination,
                    arrival,
                    proposal: None,
                },
                now,
            )
            .await?;
            queue::resolve_source(tx, LOCAL, project, source.key, now).await?;
            Ok(Some((site, filed)))
        }
    }
}

pub(super) async fn audit_movement(
    pool: &PgPool,
    org: &str,
    project: &str,
    arrival: &Value,
    site: &super::factory_intake_route_again::Placement,
    filed: super::factory_intake_route_again_file::Filed,
) {
    if let Some(moved) = filed.moved {
        let event = Event {
            org,
            actor: DISPATCHER,
            project,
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
            tracing::error!("Native intake transition audit failed: {error}");
        }
    }
}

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
    .bind(arrival.get("sourceKey").and_then(Value::as_str))
    .bind(&receipt.attempt)
    .bind(arrival)
    .fetch_one(connection)
    .await
}
