use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn simulated_recovery_matches_a_killed_isolated_publication() -> TestResult {
    for route in [Route::Restart, Route::Sweep] {
        let fixture = Fixture::new(Kill::AfterCommit).await?;
        fixture.publish_and_kill().await?;
        let (revision, parent, pending): (String, String, bool) = sqlx::query_as(
            "SELECT revision, parent, outcome IS NULL FROM flow.effect_receipt WHERE run_id=$1",
        )
        .bind(fixture.run)
        .fetch_one(&fixture.pool)
        .await?;
        assert!(pending);
        assert_eq!(fixture.published()?.as_deref(), Some(revision.as_str()));
        let effect = fixture.effect(&revision).effect;
        let prediction = lookup::simulate_observation(Some(&revision), &effect, &parent, false);
        assert_eq!(prediction, lookup::Recovery::Published);
        if route == Route::Restart {
            fixture.child("restart").await?;
        }
        fixture.child("serve").await?;
        let report = fixture.report().await?;
        assert_eq!(report["status"], "success");
        assert_eq!(report["outcomes"][0]["output"]["commit"], json!(revision));
        assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
        let (claims, messages, recorded): (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT sum(claim_no)::bigint FROM flow.step WHERE run_id=$1),
                    (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND dedupe_key LIKE 'step:%'),
                    (SELECT count(*) FROM flow.effect_receipt WHERE run_id=$1 AND outcome IS NOT NULL)",
        ).bind(fixture.run).fetch_one(&fixture.pool).await?;
        assert_eq!((claims, messages, recorded), (1, 1, 1));
    }
    Ok(())
}
