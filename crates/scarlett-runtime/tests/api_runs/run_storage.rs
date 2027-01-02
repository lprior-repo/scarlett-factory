use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{EventSource, ItemBody, PgEventSource, StreamPageRequest, start};
use scarlett_runtime::flow::store::{
    runs, shard, turn,
    types::{Record, Save},
};
use serde_json::json;

#[tokio::test]
async fn durable_event_bodies_preserve_embedded_nul() -> TestResult {
    let pool = pool().await?;
    let project = scope("nul-records")?;
    let run = start(&pool, &project, request("nul-record", "NUL record"))
        .await?
        .id;
    let shard_id = shard::for_project(project.project());
    let shard_lease = shard::claim(
        &pool,
        shard_id,
        "record-writer",
        &[scarlett_runtime::flow::owner::ENGINE_VERSION],
        30_000,
    )
    .await?
    .ok_or("shard unavailable")?;
    let lease = runs::view(&pool, &shard_lease, run)
        .await?
        .ok_or("run unavailable")?;
    let body = json!({"text": "before\0after"});
    let save = Save {
        records: vec![Record {
            origin: "host".to_owned(),
            body: body.to_string(),
        }],
        ..Save::default()
    };
    assert!(turn::save(&pool, &lease, &save).await?);

    let source = PgEventSource::new(pool, project);
    let page = source
        .read_page(StreamPageRequest {
            run,
            after: 0,
            limit: 10,
        })
        .await?;
    assert!(page.items.iter().any(|item| matches!(
        &item.body,
        ItemBody::Record { body: stored, .. } if stored == &body
    )));
    Ok(())
}

#[tokio::test]
async fn shard_claim_refuses_an_owner_with_a_nul() -> TestResult {
    let pool = pool().await?;
    let project = scope("nul-owner")?;
    let shard_id = shard::for_project(project.project());
    let error = shard::claim(
        &pool,
        shard_id,
        "record\0writer",
        &[scarlett_runtime::flow::owner::ENGINE_VERSION],
        30_000,
    )
    .await
    .err()
    .ok_or("claim with a NUL owner was admitted")?;
    assert!(error.to_string().contains("owner_id contains a NUL character"));
    Ok(())
}
