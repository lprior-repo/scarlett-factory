#![cfg(feature = "flow-engine")]

use scarlett_flow::{Event, Record};
use scarlett_runtime::flow::owner;
use scarlett_runtime::flow::store::{projects, types::Record as StoredRecord};
use serde_json::json;
use uuid::Uuid;

fn decode(records: &[StoredRecord]) -> Result<Vec<Record>, Box<dyn std::error::Error>> {
    records
        .iter()
        .map(|record| match record.origin.as_str() {
            "host" => Ok(Record::Host(serde_json::from_str(&record.body)?)),
            "engine" => Ok(serde_json::from_str(&record.body)?),
            origin => Err(format!("unexpected record origin: {origin}").into()),
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn shadow_replays_real_log_and_rejects_mutation_and_incomplete_admission()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("owner-shadow-{}", Uuid::new_v4());
    let source = "nodes: {first: {step: noop, next: last}, last: {step: noop}}\n";
    let run = owner::start_yaml(&db.pool, &project, "noop-chain", source, json!({})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&db.pool)
        .await?;
    let mut driver = owner::Owner::new(
        db.pool.clone(),
        "owner-shadow".into(),
        "owner-shadow-machine".into(),
        owner::StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..16 {
        driver.tick().await?;
        if projects::status(&db.pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    assert_eq!(
        projects::status(&db.pool, &project, run).await?.as_deref(),
        Some("success")
    );

    let stored = projects::records(&db.pool, &project, run, 0, -1, 100).await?;
    let log = decode(&stored)?;
    let finished = owner::shadow(source, &log).await?;
    assert!(finished.finished());
    assert_eq!(finished.status(), scarlett_flow::engine::RunStatus::Success);

    let mut mutated = log.clone();
    let token = mutated
        .iter_mut()
        .find_map(|record| match record {
            Record::Emitted { token, .. } => Some(token),
            _ => None,
        })
        .ok_or("completed log has no token")?;
    token.generation += 1;
    assert!(owner::shadow(source, &mutated).await.is_err());

    let admission = log
        .iter()
        .position(|record| matches!(record, Record::Host(Event::Admitted { .. })))
        .ok_or("completed log has no admission")?;
    assert!(owner::shadow(source, &log[..=admission]).await.is_err());
    Ok(())
}
