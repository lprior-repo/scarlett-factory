use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn weekly_improvements_use_the_constraint_and_do_not_duplicate(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("CREATE TABLE factory_work_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, title text, description text, revision int, created_at timestamptz, updated_at timestamptz); INSERT INTO board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind) VALUES (gen_random_uuid(),'org','p1','work','intake',0,'Intake','resting'); INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,run_id,role,outcome,failure_class) VALUES ('w1','run_end','2026-12-21T12:00Z','org','p1','w1','build','error','missing_context'), ('w2','run_end','2026-12-21T13:00Z','org','p1','w2','build','error','missing_context'), ('w3','run_end','2026-12-21T14:00Z','org','p1','w3','build','error','contract_wrong'), ('w4','run_end','2026-12-21T15:00Z','org','p2','w4','build','error','other'), ('w5','run_end','2026-12-21T15:00Z','org','p1','w5','review','error','other')").execute(&pool).await?;
    let make = || scarlett_runtime::daily::improvement_work::create_for_week(&pool, "org", "p1", "work", "build", at("2026-12-21T00:00:00Z"), at("2026-12-28T00:00:00Z"), Some("delivery"));
    let (first, second) = tokio::join!(make(), make());
    assert_eq!(first? + second?, 2);
    let titles: Vec<String> = sqlx::query_scalar("SELECT title FROM factory_work_items WHERE org_id='org' AND factory_project_id='p1' ORDER BY title").fetch_all(&pool).await?;
    assert_eq!(titles, ["Reduce contract_wrong at build", "Reduce missing_context at build"]);
    let linked: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_board_items WHERE metadata->>'objectiveId'='delivery' AND metadata->>'flowItem'='improvement' AND metadata->>'planType'='planned'").fetch_one(&pool).await?;
    assert_eq!(linked, 2);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn ranks_station_failures_within_the_project_and_report_window(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,run_id,role,outcome,failure_class) \
         SELECT id,'run_end',at::timestamptz,org,project,id,role,'error',cause FROM (VALUES \
         ('a','2026-12-22T15:00:00Z','org','p1','build','missing_context'), \
         ('b','2026-12-22T16:00:00Z','org','p1','build','missing_context'), \
         ('c','2026-12-22T17:00:00Z','org','p1','review','contract_wrong'), \
         ('d','2026-12-22T18:00:00Z','org','p2','review','contract_wrong'), \
         ('e','2026-12-23T14:00:00Z','org','p1','review','contract_wrong') \
         ) AS v(id,at,org,project,role,cause)",
    ).execute(&pool).await?;
    let report = read(&pool, None, None).await?;
    assert_eq!(serde_json::to_value(report)?["stationFailures"], json!([
        {"station":"build","class":"missing_context","runs":2},
        {"station":"review","class":"contract_wrong","runs":1}
    ]));
    Ok(())
}
