use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::projects;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const CHILD: &str = "version: scarlett/v1
steps:
  - id: seed
    set: {output: base, value: '20'}
  - id: calc
    set: {output: total, value: '$base + 22'}
  - id: end
    finish: {result: total}
";

fn parent(child: &str) -> String {
    format!(
        "finish: report
nodes:
  launch:
    step: workflow
    config: {{name: {child}}}
    select:
      - when: ${{{{ status == 'success' }}}}
        to: report
      - to: recover
  recover: {{step: noop, config: \"${{{{ 'recovered' }}}}\", next: report}}
  report: {{step: noop, join: any, config: \"${{{{ input }}}}\"}}
"
    )
}

async fn driver(pool: &PgPool, run: Uuid) -> Result<Owner<StandardPolicy>, sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        "legacy-lowering".to_owned(),
        "legacy-lowering-machine".to_owned(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn settle(
    owner: &mut Owner<StandardPolicy>,
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<(), sqlx::Error> {
    for _ in 0..48 {
        owner.tick().await?;
        if projects::status(pool, project, run).await?.as_deref() != Some("running") {
            return Ok(());
        }
    }
    Ok(())
}

async fn children(pool: &PgPool, run: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM flow.run WHERE parent_run = $1 ORDER BY run_id")
        .bind(run)
        .fetch_all(pool)
        .await
}

async fn make_legacy(pool: &PgPool, run: Uuid) -> Result<(), sqlx::Error> {
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT g.body FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = $1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let mut graph: Value = serde_json::from_slice(&body).map_err(|_| sqlx::Error::RowNotFound)?;
    let mut stripped = 0;
    for edge in graph["edges"].as_array_mut().into_iter().flatten() {
        if let Some(fields) = edge.as_object_mut()
            && fields.remove("when").is_some()
        {
            stripped += 1;
        }
    }
    assert_eq!(stripped, 1, "only the calc to end edge is guarded");
    let legacy = serde_json::to_vec(&graph).map_err(|_| sqlx::Error::RowNotFound)?;
    sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES (sha256($1), $2, $1)")
        .bind(&legacy)
        .bind(CHILD)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.run SET graph_digest = sha256($1) WHERE run_id = $2")
        .bind(&legacy)
        .bind(run)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_run_stored_before_the_set_guard_keeps_its_graph_but_is_not_launched_as_a_pinned_child()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("legacy-lowering-{}", Uuid::new_v4());
    owner::start_yaml(pool, &project, "child-current", CHILD, json!({})).await?;
    let legacy = owner::start_yaml(pool, &project, "child-legacy", CHILD, json!({})).await?;
    make_legacy(pool, legacy).await?;
    let fresh = owner::start_yaml(
        pool,
        &project,
        "parent-current",
        &parent("child-current"),
        json!({}),
    )
    .await?;
    let mut owner = driver(pool, fresh).await?;
    settle(&mut owner, pool, &project, fresh).await?;
    let report = owner::inspect(pool, &project, fresh).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"]["result"], json!(42), "{report}");
    assert_eq!(children(pool, fresh).await?, ["success"]);
    let stale = owner::start_yaml(
        pool,
        &project,
        "parent-legacy",
        &parent("child-legacy"),
        json!({}),
    )
    .await?;
    settle(&mut owner, pool, &project, stale).await?;
    let report = owner::inspect(pool, &project, stale).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"], json!("recovered"), "{report}");
    assert_eq!(children(pool, stale).await?, Vec::<String>::new());
    settle(&mut owner, pool, &project, legacy).await?;
    let report = owner::inspect(pool, &project, legacy).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"], json!(42), "{report}");
    let stored: Vec<u8> = sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
        .bind(legacy)
        .fetch_one(pool)
        .await?;
    assert_eq!(
        report["digest"],
        json!(
            stored
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_run_stored_before_the_set_guard_keeps_its_graph_and_launches_as_a_pinned_child()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("legacy-lowering-{}", Uuid::new_v4());
    owner::start_yaml(pool, &project, "child-current", CHILD, json!({})).await?;
    let legacy = owner::start_yaml(pool, &project, "child-legacy", CHILD, json!({})).await?;
    make_legacy(pool, legacy).await?;
    let fresh = owner::start_yaml(
        pool,
        &project,
        "parent-current",
        &parent("child-current"),
        json!({}),
    )
    .await?;
    let mut owner = driver(pool, fresh).await?;
    settle(&mut owner, pool, &project, fresh).await?;
    let report = owner::inspect(pool, &project, fresh).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"]["result"], json!(42), "{report}");
    assert_eq!(children(pool, fresh).await?, ["success"]);
    let stale = owner::start_yaml(
        pool,
        &project,
        "parent-legacy",
        &parent("child-legacy"),
        json!({}),
    )
    .await?;
    settle(&mut owner, pool, &project, stale).await?;
    let report = owner::inspect(pool, &project, stale).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"]["result"], json!(42), "{report}");
    assert_eq!(children(pool, stale).await?, ["success"]);
    let again = owner::start_yaml(pool, &project, "child-legacy", CHILD, json!({})).await?;
    assert_eq!(again, legacy);
    settle(&mut owner, pool, &project, legacy).await?;
    let report = owner::inspect(pool, &project, legacy).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["result"], json!(42), "{report}");
    let stored: Vec<u8> = sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
        .bind(legacy)
        .fetch_one(pool)
        .await?;
    assert_eq!(
        report["digest"],
        json!(
            stored
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_child_start_tells_the_parent_why() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("legacy-lowering-{}", Uuid::new_v4());
    let parent_run = owner::start_yaml(
        pool,
        &project,
        "parent-missing",
        &parent("no-such-child"),
        json!({}),
    )
    .await?;
    let mut owner = driver(pool, parent_run).await?;
    settle(&mut owner, pool, &project, parent_run).await?;
    let report = owner::inspect(pool, &project, parent_run).await?;
    let launch = report["outcomes"]
        .as_array()
        .and_then(|outcomes| outcomes.iter().find(|outcome| outcome["node"] == "launch"))
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(launch["class"], "invalid_workflow", "{report}");
    assert_eq!(
        launch["output"]["reason"],
        "no stored workflow matches `no-such-child` in this project",
        "{report}"
    );
    Ok(())
}
