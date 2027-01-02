use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn ranks_station_failures_within_the_project_and_report_window(pool: PgPool) {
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
    ).execute(&pool).await.unwrap();
    let report = read(&pool, None, None).await.unwrap();
    assert_eq!(serde_json::to_value(report).unwrap()["stationFailures"], json!([
        {"station":"build","class":"missing_context","runs":2},
        {"station":"review","class":"contract_wrong","runs":1}
    ]));
}
