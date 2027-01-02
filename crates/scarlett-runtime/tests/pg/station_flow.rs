use scarlett_runtime::pg::factory_open_runs::{FactoryOpenRun, FactoryOpenRunsError, open_kickoff_run};
use scarlett_runtime::pg::station_flow::Refusal;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

async fn schema(pool: &PgPool) -> TestResult {
    for sql in [
        include_str!("../../../../migrations/whole-schema-boards.sql"),
        include_str!("../../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../../migrations/0540-post-merge-checks.sql"),
        include_str!("../../../../migrations/0566-station-flow.sql"),
        include_str!("../../../../migrations/0573-station-external-work.sql"),
        include_str!("../../../../migrations/0578-controller-gate-station.sql"),
        include_str!("../../../../migrations/0610-delivery-gates.sql"),
    ] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    for (i, (phase, context)) in [("planning", "work"), ("contract", "work"),
        ("execute", "work"), ("gate", "work"), ("pr-review", "review"),
        ("merge", "work"), ("outcome", "work")].into_iter().enumerate() {
        sqlx::query("INSERT INTO board_phases(id,org_id,factory_project_id,board_key,phase_key,position,name,kind,runner)
            VALUES (gen_random_uuid(),'org','project','work',$1,$2,$1,'working',jsonb_build_object('context',$3::text))")
            .bind(phase).bind(i32::try_from(i)?).bind(context).execute(pool).await?;
    }
    Ok(())
}

async fn card(pool: &PgPool, phase: &str, metadata: Value) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar("INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,
        stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
        SELECT id,'org','project',id::text,jsonb_build_array($1::text),'[]','{}',$2,'owner',now(),now()
        FROM (SELECT gen_random_uuid() id) generated RETURNING id")
        .bind(phase).bind(metadata).fetch_one(pool).await
}

async fn start(pool: &PgPool, id: Uuid, kickoff: &str, role: &str) -> Result<(), FactoryOpenRunsError> {
    let mut tx = pool.begin().await?;
    open_kickoff_run(&mut tx, &FactoryOpenRun {
        kickoff_id: kickoff.into(), binding_id: kickoff.into(), role: role.into(), started_by: "owner".into(),
        org_id: "org".into(), factory_project_id: "project".into(), work_item_id: id.to_string(),
        work_item_name: None, session_id: kickoff.into(), thread_id: kickoff.into(), branch: "candidate".into(),
        owner_id: Some("worker".into()), heartbeat_at: Some(1), started_at: Some(1),
    }, 1).await?;
    tx.commit().await?;
    Ok(())
}

async fn end(pool: &PgPool, run: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE factory_open_runs SET ended_at=2,closed_at=2 WHERE kickoff_id=$1")
        .bind(run).execute(pool).await?;
    Ok(())
}

async fn move_card(pool: &PgPool, id: Uuid, phase: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE factory_board_items SET stages=jsonb_build_array($2::text) WHERE id=$1")
        .bind(id).bind(phase).execute(pool).await?;
    Ok(())
}

fn small() -> Value { json!({"estimatedChangedLines":300,"estimatedModules":2}) }

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn oversized_scope_cannot_create_a_kickoff(pool: PgPool) -> TestResult {
    schema(&pool).await?;
    let item = card(&pool, "execute", json!({"estimatedChangedLines":301,"estimatedModules":2})).await?;
    assert!(matches!(start(&pool, item, "oversized", "work").await,
        Err(FactoryOpenRunsError::Station(Refusal::SplitRequired))));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_open_runs").fetch_one(&pool).await?;
    assert_eq!(count, 0);
    sqlx::query("UPDATE factory_board_items SET metadata=$2 WHERE id=$1")
        .bind(item).bind(small()).execute(&pool).await?;
    start(&pool, item, "bounded", "work").await?;
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn lane_slot_survives_between_build_and_review(pool: PgPool) -> TestResult {
    schema(&pool).await?;
    sqlx::query("INSERT INTO factory_station_limits VALUES ('org','project','work','review',2)")
        .execute(&pool).await?;
    let first = card(&pool, "execute", small()).await?;
    let second = card(&pool, "execute", small()).await?;
    start(&pool, first, "build", "work").await?;
    move_card(&pool, first, "pr-review").await?;
    end(&pool, "build").await?;
    let (a, b) = tokio::join!(start(&pool, second, "other", "work"), start(&pool, first, "review", "review"));
    assert!(matches!(a, Err(FactoryOpenRunsError::Station(Refusal::LaneFull))));
    b?;
    let occupancy: (Uuid, i16, String) = sqlx::query_as("SELECT card_id,slot,station FROM factory_station_occupancy")
        .fetch_one(&pool).await?;
    assert_eq!(occupancy, (first, 1, "review".into()));
    move_card(&pool, first, "done").await?;
    end(&pool, "review").await?;
    start(&pool, second, "next", "work").await?;
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn queued_review_blocks_new_builds_even_with_no_active_reviewer(pool: PgPool) -> TestResult {
    schema(&pool).await?;
    let review = card(&pool, "pr-review", json!({})).await?;
    let first = card(&pool, "execute", small()).await?;
    let second = card(&pool, "execute", small()).await?;
    let (a, b) = tokio::join!(start(&pool, first, "first", "work"), start(&pool, second, "second", "work"));
    for status in [a, b] {
        assert!(matches!(status, Err(FactoryOpenRunsError::Station(Refusal::ReviewFull))));
    }
    move_card(&pool, review, "done").await?;
    let (a, b) = tokio::join!(start(&pool, first, "first", "work"), start(&pool, second, "second", "work"));
    assert_ne!(a.is_ok(), b.is_ok());
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn separate_station_limits_admit_only_one_concurrent_caller_each(pool: PgPool) -> TestResult {
    schema(&pool).await?;
    for (phase, role) in [("planning", "work"), ("contract", "work"), ("execute", "work"),
        ("gate", "work"), ("pr-review", "review"), ("merge", "work"), ("outcome", "work")] {
        let first = card(&pool, phase, small()).await?;
        let second = card(&pool, phase, small()).await?;
        let a = first.to_string();
        let b = second.to_string();
        let (x, y) = tokio::join!(start(&pool, first, &a, role), start(&pool, second, &b, role));
        assert!(matches!((x, y), (Ok(()), Err(FactoryOpenRunsError::Station(Refusal::StationFull)))
            | (Err(FactoryOpenRunsError::Station(Refusal::StationFull)), Ok(()))), "{phase}");
        move_card(&pool, first, "done").await?;
        move_card(&pool, second, "done").await?;
        end(&pool, &a).await?;
        end(&pool, &b).await?;
    }
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn patch_gate_waits_for_board_gate_and_fences_closed_runs(pool: PgPool) -> TestResult {
    use scarlett_runtime::pg::station_external::{claim_patch_gate, finish_patch_gate};
    schema(&pool).await?;
    let patch = card(&pool, "planning", small()).await?;
    let board_gate = card(&pool, "gate", small()).await?;
    let patch_card = patch.to_string();
    start(&pool, patch, "patch", "work").await?;
    start(&pool, board_gate, "board-gate", "work").await?;
    assert!(claim_patch_gate(&pool, "org", "project", &patch_card, "patch").await?.is_none());
    end(&pool, "board-gate").await?;
    let token = claim_patch_gate(&pool, "org", "project", &patch_card, "patch").await?.ok_or("patch gate was not admitted")?;
    assert!(matches!(start(&pool, board_gate, "next-gate", "work").await,
        Err(FactoryOpenRunsError::Station(Refusal::StationFull))));
    let started = chrono::Utc::now();
    finish_patch_gate(&pool, "org", "project", token, started, false).await?;
    assert!(matches!(finish_patch_gate(&pool, "org", "project", token, started, true).await, Err(sqlx::Error::RowNotFound)));
    let attempt: (Uuid, bool) = sqlx::query_as("SELECT card_id,passed FROM factory_delivery_gates
        WHERE org_id='org' AND factory_project_id='project' AND token=$1")
        .bind(token).fetch_one(&pool).await?;
    assert_eq!(attempt, (patch, false));
    start(&pool, board_gate, "next-gate", "work").await?;
    end(&pool, "patch").await?;
    assert!(matches!(claim_patch_gate(&pool, "org", "project", &patch_card, "patch").await, Err(sqlx::Error::RowNotFound)));
    Ok(())
}

async fn post_merge_check(pool: &PgPool, card: Uuid, status: &str, second: i64) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,merge_commit_sha,
        check_kind,status,created_at,verified_repository,verified_branch) VALUES
        ('org','project',gen_random_uuid(),$1,$2,'specification',$3,to_timestamp($4::float8),
         CASE WHEN $4::float8>1 THEN 'sample/repo' END,CASE WHEN $4::float8>1 THEN 'trunk' END)")
        .bind(card.to_string()).bind(format!("{second:040x}")).bind(status).bind(second as f64)
        .execute(pool).await?;
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn red_main_holds_matching_areas_until_their_newer_green_check(pool: PgPool) -> TestResult {
    schema(&pool).await?;
    let broken = card(&pool, "done", json!({"repoArea":"storage"})).await?;
    let same = card(&pool, "planning", json!({"repoArea":"storage"})).await?;
    let other = card(&pool, "planning", json!({"repoArea":"frontend"})).await?;
    post_merge_check(&pool, broken, "failed", 1).await?;
    start(&pool, same, "unverified", "work").await?;
    end(&pool, "unverified").await?;
    post_merge_check(&pool, broken, "failed", 2).await?;
    use scarlett_runtime::pg::station_external::{claim_board_merge, release};
    assert!(claim_board_merge(&pool, "org", "project", "work", Some("storage"), same).await?.is_none());
    let lease = claim_board_merge(&pool, "org", "project", "work", Some("frontend"), other)
        .await?.ok_or("unaffected area was blocked")?;
    release(&pool, lease).await?;
    let unaffected = claim_board_merge(&pool, "org", "project", "work", Some("frontend"), same)
        .await?.ok_or("unaffected area was blocked")?;
    release(&pool, unaffected).await?;
    assert!(claim_board_merge(&pool, "org", "project", "work", Some("storage"), same).await?.is_none());
    post_merge_check(&pool, other, "passed", 3).await?;
    let (same_result, other_result) = tokio::join!(start(&pool, same, "blocked", "work"), start(&pool, other, "other", "work"));
    assert!(matches!(same_result, Err(FactoryOpenRunsError::Station(Refusal::RedMain))));
    other_result?;
    end(&pool, "other").await?;
    post_merge_check(&pool, broken, "passed", 4).await?;
    start(&pool, same, "recovered", "work").await?;
    Ok(())
}
