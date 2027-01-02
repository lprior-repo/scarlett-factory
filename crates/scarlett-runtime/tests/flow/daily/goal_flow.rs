use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_goal_flow_uses_scoped_landings_not_terminal_cards(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("goals.json");
    std::fs::write(&path, json!({"objectives":[{"id":"delivery","factory_project_id":"p1","title":"Delivery","domain":"core","since":"2026-12-01T00:00:00Z","key_results":[{"id":"success","metric":"run_success","target_percent":90}]}]}).to_string())?;
    for (project, item, kind, started, finished, usd) in [
        ("p1", "old", "defect", "2026-12-21T15:00:00Z", "2026-12-21T19:00:00Z", 4),
        ("p1", "new", "feature", "2026-12-22T15:00:00Z", "2026-12-22T17:00:00Z", 7),
        ("p2", "foreign", "feature", "2026-12-22T15:00:00Z", "2026-12-22T16:00:00Z", 9),
        ("p1", "future", "feature", "2026-12-23T15:00:00Z", "2026-12-23T16:00:00Z", 10),
        ("p1", "done-only", "debt", "2026-12-22T15:00:00Z", "2026-12-22T17:00:00Z", 2),
    ] {
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org',$1,$2,'[]',$3,'{}',$4,'owner',$5,$6)")
            .bind(project).bind(item).bind(json!([{"stage":"contract","enteredAt":started},{"stage":"done","enteredAt":finished}]))
            .bind(json!({"objectiveId":"delivery","flowItem":kind})).bind(at(started)).bind(at(finished)).execute(&pool).await?;
        if item == "done-only" { continue; }
        sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,costs_complete,landed_at) VALUES ('org',$1,$2,gen_random_uuid(),'sha',1,true,$3)")
            .bind(project).bind(item).bind(at(finished)).execute(&pool).await?;
        sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,outcome,cost_usd) VALUES ($2,'run_end',$3,'org',$1,$2,$2,'complete',$4::int4::numeric)")
            .bind(project).bind(item).bind(at(finished)).bind(usd).execute(&pool).await?;
    }
    let report = read(&pool, Some(&path), None).await?;
    let flow = &report.goals[0].flow;
    assert_eq!((flow.merged.previous, flow.merged.value), (Some(1.0), Some(1.0)));
    assert_eq!((flow.features.previous, flow.features.value), (Some(0.0), Some(1.0)));
    assert_eq!(flow.debt.value, Some(0.0));
    assert!(!flow.consistently_fast);
    assert_eq!((flow.median_ms.previous, flow.median_ms.value), (Some(14_400_000.0), Some(7_200_000.0)));
    assert_eq!((flow.spend_usd.previous, flow.spend_usd.value), (Some(4.0), Some(7.0)));
    let weekly = read(&pool, Some(&path), Some("2026-12-23")).await?;
    assert_eq!(weekly.weekly_goal_comparison[0].flow.merged.value, Some(0.0));
    let zone = FixedOffset::west_opt(6 * 3600).ok_or("invalid fixture UTC offset")?;
    let next = super::report(&pool, Some(&path), "org", "p1", None, (at("2027-01-05T20:00:00Z"),&zone)).await?;
    assert_eq!((next.weekly_goal_comparison[0].flow.merged.previous, next.weekly_goal_comparison[0].flow.merged.value), (Some(3.0), Some(0.0)));
    assert_eq!((next.quarterly_goal_comparison[0].flow.merged.previous, next.quarterly_goal_comparison[0].flow.merged.value), (Some(0.0), Some(3.0)));
    let monthly = next.monthly_goals.ok_or("expected monthly goals report")?;
    let flow = monthly.goals[0].flow.as_ref().ok_or("expected monthly goal flow")?;
    assert_eq!((flow.spend_usd.previous, flow.spend_usd.value), (None, Some(21.0)));
    Ok(())
}
