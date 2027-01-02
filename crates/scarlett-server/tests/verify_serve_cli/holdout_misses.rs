use super::*;
use scarlett_runtime::run_start::checkout::exchange::VerificationFailure;

#[tokio::test]
async fn a_visible_pass_and_hidden_failure_records_one_scoped_miss() -> TestResult {
    const NAME: &str = "holdout_misses::a_visible_pass_and_hidden_failure_records_one_scoped_miss";
    let Some(lab) = child_lab() else {
        let lab = Lab::new()?;
        lab.hide_tests(&[("REQ-negative", ADDS_NEGATIVE)])?;
        let verifier = lab.serve()?;
        lab.as_server(NAME, "500")?;
        assert_eq!(lab.receipts()?, 0);
        assert!(verifier.terminate()?.success());
        return Ok(());
    };
    let source = fixed().replace("a + b", "if a < 0 { 0 } else { a + b }");
    let (checkout, tree, pool, schema) = leased_checkout(&lab, &source).await?;
    let lease = checkout.publication_lease().ok_or("missing lease")?;
    for _ in 0..2 {
        let failure = checkout
            .await_independent_receipt(&tree, BRANCH, "fixture", 2, turn_end(600), || async {
                checkout.publication_lease_current().await == Ok(true)
            })
            .await
            .err()
            .ok_or("independent review accepted an overfit candidate")?;
        assert!(
            matches!(&failure, VerificationFailure::Holdout(clause) if clause == "REQ-negative")
        );
        assert!(!failure.to_string().contains("613"));
    }
    let rows = sqlx::query_as::<_, (String, String, String, String, i64)>(
        "SELECT r.code, r.clause, r.tree, r.message, r.generation
         FROM factory_verification_rejections r
         JOIN factory_pending_starts p ON p.id = r.task_id
         WHERE p.org_id = 'local' AND p.factory_project_id = 'project' AND p.id = $1::uuid",
    )
    .bind(Uuid::parse_str(&lease.task_id)?)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rows,
        vec![(
            "holdout_failed".into(),
            "REQ-negative".into(),
            tree,
            "A hidden test shows that a requirement is not met".into(),
            3,
        )]
    );
    drop_schema(pool, &schema).await
}
