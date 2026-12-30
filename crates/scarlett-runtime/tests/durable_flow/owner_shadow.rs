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
    let same = owner::compare_run(&db.pool, &project, run, None, source).await?;
    assert_eq!(same["matched"], true);
    assert_eq!(same["records"], log.len());
    assert!(
        owner::compare_run(&db.pool, "another", run, None, source)
            .await
            .is_err()
    );
    assert!(
        owner::compare_run(&db.pool, &project, run, Some(1), source)
            .await
            .is_err()
    );

    let changed =
        "nodes: {first: {step: noop, config: {message: private}, next: last}, last: {step: noop}}";
    let delta = owner::compare_run(&db.pool, &project, run, Some(0), changed).await?;
    let dispatched = log
        .iter()
        .position(|item| {
            matches!(
                item,
                Record::Host(Event::Admitted {
                    firing: Some(_),
                    ..
                })
            )
        })
        .ok_or("no step admission")?;
    assert_eq!(delta["matched"], false);
    assert_eq!(
        delta["first_difference"],
        json!({"record":dispatched,"kind":"command"})
    );
    assert!(!delta.to_string().contains("private"));
    let remapped =
        "nodes: {first: {step: noop, next: {to: last, map: '${{ 17 }}'}}, last: {step: noop}}";
    let route = owner::compare_run(&db.pool, &project, run, Some(0), remapped).await?;
    let emission = log
        .iter()
        .position(|r| matches!(r, Record::Emitted{token,..} if token.from.get()!=0))
        .ok_or("no emitted token")?;
    assert_eq!(
        route["first_difference"],
        json!({"record":emission,"kind":"record"})
    );
    let other_kind =
        "nodes: {first: {step: model, config: {prompt: compute}, next: last}, last: {step: noop}}";
    let paid = owner::compare_run(&db.pool, &project, run, None, other_kind).await?;
    assert_eq!(paid["matched"], false);
    let after = projects::records(&db.pool, &project, run, 0, -1, 100).await?;
    assert_eq!(decode(&after)?, log);
    let effects:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM flow.step WHERE run_id=$1 AND queue='model'),
                (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NULL),
                (SELECT coalesce(sum(reserved_microusd),0)::bigint FROM flow.record WHERE run_id=$1)")
        .bind(run).fetch_one(&db.pool).await?;
    assert_eq!(effects, (0, 0, 0));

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
