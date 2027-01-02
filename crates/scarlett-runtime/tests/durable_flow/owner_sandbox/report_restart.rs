use super::*;

#[tokio::test]
#[ignore = "requires PostgreSQL and SCARLETT_FLOW_SANDBOX_TEST=yes"]
async fn command_report_survives_owner_replacement() -> Test {
    if std::env::var("SCARLETT_FLOW_SANDBOX_TEST").as_deref() != Ok("yes") {
        return Err("SCARLETT_FLOW_SANDBOX_TEST=yes is required".into());
    }
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let tmp = tempfile::tempdir()?;
    let source = "nodes:\n  build: {run: 'printf command-result', next: confirm}\n  confirm: {step: ask, config: {question: Ready}}\n";
    let (mut first, spaces, run) = setup(pool, tmp.path().to_owned(), source).await?;
    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "report-worker".into(),
        model: None,
        judge: None,
        publish: None,
        remote: None,
    };
    assert!(worker.tick("sandbox").await?);
    for _ in 0..16 {
        first.tick().await?;
        let report = owner::inspect(pool, PROJECT, run).await?;
        if report["questions"]
            .as_array()
            .is_some_and(|q| !q.is_empty())
        {
            break;
        }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "running");
    assert_eq!(before["outcomes"][0]["node"], "build");
    assert_eq!(before["outcomes"][0]["output"]["stdout"], "command-result");
    assert_eq!(before["questions"][0]["question"], "Ready");
    let shard: i16 =
        sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id=$1 AND run_id=$2")
            .bind(PROJECT)
            .bind(run)
            .fetch_one(pool)
            .await?;
    drop(first);
    super::super::expire(pool, shard).await?;
    let mut second = Owner::new(
        pool.to_owned(),
        "report-replacement".into(),
        "scheduler".into(),
        StandardPolicy::default(),
    );
    assert!(second.claim(shard).await?);
    second.tick().await?;
    assert_eq!(owner::inspect(pool, PROJECT, run).await?, before);
    drop(second);
    drop(spaces);
    Ok(())
}
