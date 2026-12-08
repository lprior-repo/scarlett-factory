//! Dry-run Route Again (`MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run`) files an unowned arrival as a
//! legacy `work_items` card, the store the dispatcher's linked-item upsert writes.

use chrono::{DateTime, SecondsFormat, SubsecRound, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool, types::Json};

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_order_routes::OrderError;
use super::factory_intake_route_again::{LOCAL, Placement, Resolution, Source};
use super::factory_intake_route_again_file::{Filing, insert_receipt, required_text, source_type};
use super::factory_intake_route_again_queue::{self as queue, DISPATCHER, Receipt};

/// Settles one ready arrival against the legacy card store. Only unowned arrivals that enter at
/// their board's initial phase are filed; the rest leave the receipt for later slices.
pub(super) async fn settle(
    pool: &PgPool,
    feed: &Feed,
    owner: &str,
    receipt: &Receipt,
    source: &Source<'_>,
    arrival: &Value,
    resolution: Option<Resolution>,
) -> Result<bool, OrderError> {
    let project = &receipt.project;
    if let Some(Resolution::Placed(site)) = &resolution
        && (!site.cold || site.destination != site.initial)
    {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    source.lock(&mut tx, project).await?;
    if is_linked(&mut tx, source, project).await? {
        return Ok(false);
    }
    let now = Utc::now().trunc_subsecs(3);
    if !queue::claim(&mut tx, receipt, owner, now).await? {
        return Ok(false);
    }
    let mut placed = false;
    match &resolution {
        None => {}
        Some(Resolution::NotRouted(reason)) => {
            queue::record_history(&mut tx, receipt, arrival, Err(reason.as_str()), now).await?;
        }
        Some(Resolution::Placed(site)) => {
            queue::record_history(&mut tx, receipt, arrival, Ok(site), now).await?;
            file(&mut tx, project, receipt, site, arrival, now).await?;
            queue::resolve_source(&mut tx, project, source.key, now).await?;
            placed = true;
        }
    }
    queue::complete(&mut tx, receipt, owner, now).await?;
    tx.commit().await?;
    if placed && let Err(error) = bump_board_version(pool, LOCAL, project).await {
        eprintln!("Native Route Again board invalidation failed: {error}");
    }
    feed.touch(project);
    Ok(true)
}

async fn is_linked(
    connection: &mut PgConnection,
    source: &Source<'_>,
    project: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM work_items
            WHERE org_id = $1 AND factory_project_id = $2 AND source_key = $3)",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(format!(
        "{}:{}:{}",
        source.integration, source.kind, source.key
    ))
    .fetch_one(connection)
    .await
}

async fn file(
    connection: &mut PgConnection,
    project: &str,
    receipt: &Receipt,
    site: &Placement,
    arrival: &Value,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let source = required_text(arrival, "source")?;
    let external_id = required_text(arrival, "sourceKey")?;
    let title = required_text(arrival, "title")?;
    let (integration, kind) = source_type(source);
    let mut external =
        json!({"integrationId": integration, "type": kind, "externalId": external_id});
    if let Some(url) = arrival["url"].as_str().filter(|url| !url.is_empty()) {
        external["url"] = json!(url);
    }
    let mut metadata = Map::new();
    for (key, value) in arrival["metadata"].as_object().into_iter().flatten() {
        if key != "__proto__" {
            metadata.insert(key.clone(), value.clone());
        }
    }
    metadata.insert(
        "factoryRuleMaterializationKey".into(),
        json!(receipt.attempt),
    );
    let history = json!([{
        "stage": site.initial,
        "enteredAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
        "by": DISPATCHER,
    }]);
    let card: String = sqlx::query_scalar(
        "INSERT INTO work_items
            (id, org_id, factory_project_id, board, external_source, source_key, title, description,
             stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, '{}'::jsonb, $10, 1, $11, $12, $12)
         RETURNING id::text",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(&site.board)
    .bind(Json(external))
    .bind(format!("{integration}:{kind}:{external_id}"))
    .bind(title)
    .bind(arrival["description"].as_str().filter(|text| !text.is_empty()))
    .bind(Json([&site.initial]))
    .bind(Json(history))
    .bind(Json(metadata))
    .bind(DISPATCHER)
    .bind(now)
    .fetch_one(&mut *connection)
    .await?;
    let filing = Filing {
        org: LOCAL,
        project,
        attempt: &receipt.attempt,
        board: &site.board,
        route: &site.route,
        initial: &site.initial,
        destination: &site.destination,
        arrival,
    };
    insert_receipt(
        connection,
        &filing,
        &card,
        "initial-entry",
        &site.initial,
        1,
        now,
    )
    .await?;
    Ok(())
}
