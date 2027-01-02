use super::*;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn partial_success_report_preserves_original_failure_class() -> Test {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    fund(pool, PRICE).await?;
    let source = "nodes: {summarize: {step: model, config: {prompt: test}, retry: {attempts: 1, accept_partial: true, classes: [transient]}}}";
    let (run, _, mut driver) = start(pool, source, PRICE).await?;
    let pending = owner::inspect(pool, PROJECT, run).await?;
    assert!(pending["elapsed_ms"].is_null());
    assert_eq!(pending["recorded_steering_count"], 0);
    assert_eq!(pending["human_intervention_count"], 0);
    let claim = steps::claim(pool, "model", MACHINE, "partial-worker", 30_000)
        .await?
        .ok_or("model not queued")?;
    assert_eq!(claim.key.run_id, run);
    let mut failure = Outcome::new(Status::Failure, json!({"partial": "saved"}));
    failure.class = Some("transient".to_owned());
    assert!(steps::complete(pool, &claim, &results::finish(claim.key, failure)?).await?);
    for _ in 0..16 {
        driver.tick().await?;
        let report = owner::inspect(pool, PROJECT, run).await?;
        if report["status"] == "success" {
            assert!(report["elapsed_ms"].as_i64().is_some_and(|elapsed| elapsed >= 0));
            assert_eq!(report["recorded_steering_count"], 0);
            assert_eq!(report["human_intervention_count"], 0);
            assert_eq!(report["outcomes"][0]["status"], "partial_success");
            assert_eq!(report["outcomes"][0]["output"], json!({"partial": "saved"}));
            assert_eq!(report["outcomes"][0]["original"]["status"], "failure");
            assert_eq!(report["outcomes"][0]["original"]["class"], "transient");
            return Ok(());
        }
    }
    Err("run did not complete".into())
}
