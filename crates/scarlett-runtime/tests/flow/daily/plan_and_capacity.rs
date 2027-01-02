use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_plan_compares_the_four_classifications_at_their_decision_dates(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let rows = [
        ("p1","planned","2026-12-22T16:00:00Z",None),
        ("p1","unplanned","2026-12-22T16:00:00Z",None),
        ("p1","canceled","2026-11-05T16:00:00Z",Some("2026-12-22T19:00:00Z")),
        ("p1","aged","2026-11-05T16:00:00Z",Some("2026-12-22T19:00:00Z")),
        ("p1","planned","2026-12-21T16:00:00Z",None),
        ("p2","planned","2026-12-22T16:00:00Z",None),
        ("p1","aged","2026-11-05T16:00:00Z",Some("2026-12-23T14:00:00Z")),
    ];
    for (project,class,created,closed) in rows {
        let history = closed.map_or_else(|| json!([]), |at| json!([{"stage":"canceled","enteredAt":at}]));
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
         VALUES (gen_random_uuid(),'org',$1,gen_random_uuid()::text,'[]',$2,'{}',$3,'owner',$4,$4)")
            .bind(project).bind(history).bind(json!({"planType":class})).bind(at(created)).execute(&pool).await?;
    }
    let plan = read(&pool, None, None).await?.plan_vs_actual.ok_or("missing plan comparison")?;
    assert_eq!((plan.planned.previous,plan.planned.value), (Some(100.0),Some(25.0)));
    for measure in [plan.unplanned, plan.canceled, plan.aged] {
        assert_eq!((measure.previous,measure.value), (Some(0.0),Some(25.0)));
    }
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn monthly_capacity_matches_dispatch_at_utc_boundary(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("INSERT INTO factory_work_item_landings
     (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,landing_tier,attempts,costs_complete,landed_at,lane,size,planned)
     SELECT 'org','p1',index::text,gen_random_uuid(),'merge','mid',1,true,'2026-12-01T00:00Z','work','M',true
     FROM generate_series(1,9) AS s(index);
     INSERT INTO factory_work_item_landings
     (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,landing_tier,attempts,costs_complete,landed_at,lane,size,planned)
     SELECT org,project,item,gen_random_uuid(),'merge','mid',1,true,landed,'work','S',planned FROM (VALUES
       ('org','p1','older','2026-11-15'::timestamptz,true), ('org','p1','next','2027-01-01',true),
       ('org','p2','other','2026-12-01',true), ('org','p1','unplanned','2026-12-02',false)
     ) AS landings(org,project,item,landed,planned);").execute(&pool).await?;
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let value = report(&pool, None, "org", "p1", Some(day("2027-01-02")),
                       (at("2027-01-03T20:00:00Z"), &zone)).await?;
    let (capacity, _) = value.monthly_capacity.split_first().ok_or("expected monthly capacity")?;
    assert_eq!(capacity.from, at("2026-12-01T00:00:00Z"));
    assert_eq!((capacity.planned_merges,capacity.previous_planned_merges,capacity.next_capacity), (27,2,Some(27)));
    let mut tx = pool.begin().await?;
    let observed = scarlett_runtime::run_api::landing_capacity::observed(
        &mut tx,"org","p1","work","mid",capacity.from,capacity.to).await?;
    assert_eq!(observed, capacity.next_capacity);
    tx.rollback().await?;
    Ok(())
}
