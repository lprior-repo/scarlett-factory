use scarlett_runtime::flow::store::{codec, shard};
use sqlx::Row;
use tokio::task::JoinSet;
use uuid::Uuid;

#[tokio::test]
#[ignore]
async fn concurrent_starts_same_key_create_one_run_and_one_start_event() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = db.pool.clone();
    let mut tasks = JoinSet::new();
    for _ in 0..32 {
        let pool = pool.clone();
        tasks.spawn(async move {
            crate::seed_run(
                &pool,
                "project-a",
                "deploy",
                "{\"nodes\":[]}",
                1,
                "{\"input\":1}",
                None,
            )
            .await
        });
    }
    let mut ids = Vec::new();
    while let Some(result) = tasks.join_next().await {
        ids.push(result.map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??);
    }
    let first = ids[0];
    assert!(ids.iter().all(|id| *id == first));
    let run_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind("project-a")
    .bind("deploy")
    .fetch_one(&pool)
    .await?;
    let start_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(first)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_count, 1);
    assert_eq!(start_count, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn start_key_isolated_by_project() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first = crate::seed_run(
        &db.pool,
        "project-a",
        "same",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    let second = crate::seed_run(
        &db.pool,
        "project-b",
        "same",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    assert_ne!(first, second);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE start_key = $1")
        .bind("same")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(count, 2);
    let project_graph = crate::seed_run(
        &db.pool,
        "project-a",
        "same",
        "{\"nodes\":[9]}",
        1,
        "{}",
        None,
    )
    .await;
    assert!(project_graph.is_err());
    let project_version = crate::seed_run(
        &db.pool,
        "project-a",
        "same",
        "{\"nodes\":[]}",
        2,
        "{}",
        None,
    )
    .await;
    assert!(project_version.is_err());
    let project_input = crate::seed_run(
        &db.pool,
        "project-a",
        "same",
        "{\"nodes\":[]}",
        1,
        "{\"changed\":true}",
        None,
    )
    .await;
    assert!(project_input.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn finished_duplicate_returns_original_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first = crate::seed_run(
        &db.pool,
        "project-a",
        "finished",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    let result = codec::pack("{\"output\":7}")?;
    sqlx::query(
        "UPDATE flow.run SET status = 'success', finished_at = clock_timestamp(), result = $2 \
         WHERE run_id = $1",
    )
    .bind(first)
    .bind(result)
    .execute(&db.pool)
    .await?;
    let duplicate = crate::seed_run(
        &db.pool,
        "project-a",
        "finished",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    assert_eq!(duplicate, first);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind("project-a")
    .bind("finished")
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(count, 1);
    let row = sqlx::query(
        "SELECT result AS result, \
         (SELECT count(*) FROM flow.inbox WHERE run_id = flow.run.run_id AND dedupe_key = 'start') AS starts, \
         (SELECT count(*) FROM flow.record WHERE run_id = flow.run.run_id) AS records \
         FROM flow.run WHERE run_id = $1",
    )
    .bind(first)
    .fetch_one(&db.pool)
    .await?;
    let result_bytes: Option<Vec<u8>> = row.try_get("result")?;
    let starts: i64 = row.try_get("starts")?;
    let records: i64 = row.try_get("records")?;
    let result = result_bytes.as_deref().map(codec::unpack).transpose()?;
    assert_eq!(result.as_deref(), Some("{\"output\":7}"));
    assert_eq!(starts, 1);
    assert_eq!(records, 0);
    let graph_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.graph")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(graph_count, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn mismatched_pins_do_not_replace_existing_start() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first = crate::seed_run(
        &db.pool,
        "project-a",
        "pinned",
        "{\"nodes\":[1]}",
        1,
        "{\"x\":1}",
        None,
    )
    .await?;
    let graph_mismatch = crate::seed_run(
        &db.pool,
        "project-a",
        "pinned",
        "{\"nodes\":[2]}",
        1,
        "{\"x\":1}",
        None,
    )
    .await;
    assert!(graph_mismatch.is_err());
    let version_mismatch = crate::seed_run(
        &db.pool,
        "project-a",
        "pinned",
        "{\"nodes\":[1]}",
        2,
        "{\"x\":1}",
        None,
    )
    .await;
    assert!(version_mismatch.is_err());
    let input_mismatch = crate::seed_run(
        &db.pool,
        "project-a",
        "pinned",
        "{\"nodes\":[1]}",
        1,
        "{\"x\":2}",
        None,
    )
    .await;
    assert!(input_mismatch.is_err());
    let row = sqlx::query("SELECT engine_version, graph_digest, (SELECT source FROM flow.graph WHERE digest = graph_digest) AS graph, (SELECT body FROM flow.inbox WHERE run_id = flow.run.run_id AND dedupe_key = 'start') AS input FROM flow.run WHERE run_id = $1")
        .bind(first)
        .fetch_one(&db.pool)
        .await?;
    let version: i32 = row.try_get("engine_version")?;
    let graph: String = row.try_get("graph")?;
    let input_bytes: Vec<u8> = row.try_get("input")?;
    let input = codec::unpack(&input_bytes)?;
    assert_eq!(version, 1);
    assert_eq!(graph, "{\"nodes\":[1]}");
    assert_eq!(input, "{\"x\":1}");
    let graph_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.graph")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(graph_count, 1);
    let record_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(first)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(record_count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn unknown_engine_version_is_skipped_by_claim() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run = crate::seed_run(
        &db.pool,
        "project-a",
        "unknown",
        "{\"nodes\":[]}",
        99,
        "{}",
        None,
    )
    .await?;
    let shard_id = shard::provision(&db.pool, 99).await?[shard::for_project("project-a") as usize];
    assert!(
        shard::claim(&db.pool, shard_id, "worker", &[1], 30_000)
            .await?
            .is_none()
    );
    let shard_lease = shard::claim(&db.pool, shard_id, "worker", &[1, 99], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard unavailable".to_owned()))?;
    let live = shard::live(&db.pool, &shard_lease).await?;
    assert_eq!(live.len(), 1);
    assert_eq!((live[0].run_id, live[0].version), (run, 99));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn parent_depth_is_limited_and_missing_parent_is_refused() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let missing = Uuid::new_v4();
    let absent = crate::seed_run(
        &db.pool,
        "project-a",
        "missing-parent",
        "{\"nodes\":[]}",
        1,
        "{}",
        Some(missing),
    )
    .await;
    assert!(absent.is_err());
    let absent_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind("project-a")
    .bind("missing-parent")
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(absent_count, 0);
    let mut parent = None;
    for depth in 0..=8 {
        let key = format!("parent-{depth}");
        let run = crate::seed_run(
            &db.pool,
            "project-a",
            &key,
            "{\"nodes\":[]}",
            1,
            "{}",
            parent,
        )
        .await?;
        parent = Some(run);
    }
    let too_deep = crate::seed_run(
        &db.pool,
        "project-a",
        "parent-9",
        "{\"nodes\":[]}",
        1,
        "{}",
        parent,
    )
    .await;
    assert!(too_deep.is_err());
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind("project-a")
    .bind("parent-9")
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn step_composite_foreign_key_rejects_mismatched_shard() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    scarlett_runtime::flow::store::schema::install(&db.pool).await?;
    scarlett_runtime::flow::store::schema::install(&db.pool).await?;
    let run = crate::seed_run(&db.pool, "project-a", "fk", "{\"nodes\":[]}", 1, "{}", None).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&db.pool)
        .await?;
    let wrong = shard::provision(&db.pool, 2).await?[shard::for_project("project-a") as usize];
    assert_ne!(wrong, shard);
    let error = sqlx::query("INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, body, repeat, machine) VALUES ($1, $2, 0, 1, 0, 'q', $3, 'safe', 'm')")
        .bind(run)
        .bind(wrong)
        .bind(codec::pack("{}")?)
        .execute(&db.pool)
        .await
        .expect_err("mismatched run and shard must be rejected");
    assert_eq!(
        error
            .as_database_error()
            .and_then(|db| db.code())
            .as_deref(),
        Some("23503")
    );
    sqlx::query("INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, body, repeat, machine) VALUES ($1, $2, 0, 2, 0, 'q', $3, 'safe', 'm')")
        .bind(run)
        .bind(shard)
        .bind(codec::pack("{}")?)
        .execute(&db.pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn concurrent_conflicting_starts_keep_one_pinned_winner() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = db.pool.clone();
    let mut tasks = JoinSet::new();
    for (graph, version) in [("{\"winner\":1}", 1), ("{\"winner\":2}", 2)] {
        let pool = pool.clone();
        tasks.spawn(async move {
            let result =
                crate::seed_run(&pool, "project-a", "race", graph, version, "{}", None).await;
            (graph, version, result)
        });
    }
    let mut outcomes = Vec::new();
    while let Some(result) = tasks.join_next().await {
        outcomes.push(result.map_err(|error| sqlx::Error::Protocol(error.to_string().into()))?);
    }
    let (graph, version, winner) = outcomes
        .iter()
        .find_map(|&(graph, version, ref result)| {
            result.as_ref().ok().map(|id| (graph, version, *id))
        })
        .ok_or_else(|| sqlx::Error::Protocol("no start winner".to_owned()))?;
    assert!(outcomes.iter().any(|(_, _, result)| matches!(
        result,
        Err(sqlx::Error::Protocol(reason)) if reason == "start conflict"
    )));
    sqlx::query(
        "UPDATE flow.run SET status = 'success', finished_at = clock_timestamp() WHERE run_id = $1",
    )
    .bind(winner)
    .execute(&pool)
    .await?;
    let duplicate = crate::seed_run(&pool, "project-a", "race", graph, version, "{}", None).await;
    assert_eq!(duplicate?, winner);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind("project-a")
    .bind("race")
    .fetch_one(&pool)
    .await?;
    let starts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(winner)
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 1);
    assert_eq!(starts, 1);
    Ok(())
}
