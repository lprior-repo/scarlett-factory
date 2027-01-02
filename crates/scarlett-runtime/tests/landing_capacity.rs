use chrono::{TimeZone, Utc};
use scarlett_runtime::run_api::landing_capacity::observed;
use sqlx::PgPool;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn capacity_uses_only_scoped_planned_known_landings(pool: PgPool) {
    sqlx::raw_sql(include_str!("../../../migrations/0547-work-item-landings.sql")).execute(&pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../migrations/0554-landing-capacity-dimensions.sql")).execute(&pool).await.unwrap();
    let from = Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap();
    let to = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
    for index in 0..9 {
        sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,landing_tier,attempts,costs_complete,landed_at,lane,size,planned) VALUES ('org','project',$1,gen_random_uuid(),'sha','base',1,true,$2,'work','M',true)")
            .bind(index.to_string()).bind(from).execute(&pool).await.unwrap();
    }
    let mut transaction = pool.begin().await.unwrap();
    assert_eq!(observed(&mut transaction, "org", "project", "work", "base", from, to).await.unwrap(), None);
    transaction.commit().await.unwrap();
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,landing_tier,attempts,costs_complete,landed_at,lane,size,planned) VALUES ('org','project','older',gen_random_uuid(),'sha','base',1,true,$1,'work','M',true),('org','other','foreign',gen_random_uuid(),'sha','base',1,true,$2,'work','M',true),('org','project','unplanned',gen_random_uuid(),'sha','base',1,true,$2,'work','M',false),('org','project','unknown',gen_random_uuid(),'sha','base',1,true,$2,NULL,NULL,true)")
        .bind(from - chrono::Duration::days(1)).bind(from).execute(&pool).await.unwrap();
    let mut transaction = pool.begin().await.unwrap();
    assert_eq!(observed(&mut transaction, "org", "project", "work", "base", from, to).await.unwrap(), Some(27));
    assert_eq!(observed(&mut transaction, "org", "other", "work", "base", from, to).await.unwrap(), None);
    transaction.commit().await.unwrap();
}
