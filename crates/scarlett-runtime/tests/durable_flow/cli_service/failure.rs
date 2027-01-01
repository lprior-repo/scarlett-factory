use super::*;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn service_exits_unsuccessfully_when_worker_polling_fails_after_readiness() -> Test {
    let db = super::super::blank_fixture()
        .await
        .map_err(|_| "create database failed")?;
    owner::install(&db.pool)
        .await
        .map_err(|_| "install failed")?;
    let root = tempfile::tempdir().map_err(|_| "create root failed")?;
    let mut child = service(&db.pool, root.path())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "spawn service failed")?;
    let result = timeout(DEADLINE, async {
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let stderr = child.stderr.take().ok_or("missing stderr")?;
        let mut lines = BufReader::new(stdout).lines();
        let ready = lines
            .next_line()
            .await
            .map_err(|_| "read readiness failed")?
            .ok_or("missing readiness")?;
        let ready: Value = serde_json::from_str(&ready).map_err(|_| "invalid readiness JSON")?;
        assert_eq!(ready.get("ready"), Some(&json!(true)));
        assert_eq!(ready.get("jobs"), Some(&json!(1)));
        assert_eq!(ready.get("version"), Some(&json!(owner::ENGINE_VERSION)));

        // Even an idle worker filters candidates by local_lease on every poll.
        // Renaming the column in the test-owned database deterministically
        // breaks the next worker (and owner) poll, so supervision must fail
        // rather than drain gracefully.
        sqlx::query("ALTER TABLE flow.step RENAME COLUMN local_lease TO unavailable_lease")
            .execute(&db.pool)
            .await
            .map_err(|_| "disable worker polling failed")?;
        let status = child.wait().await.map_err(|_| "wait failed")?;
        assert_eq!(status.code(), Some(1));
        assert!(!status.success());
        assert!(
            lines
                .next_line()
                .await
                .map_err(|_| "read EOF failed")?
                .is_none(),
            "supervision reported a second stdout line instead of exiting"
        );
        let mut stderr_bytes = Vec::new();
        BufReader::new(stderr)
            .read_to_end(&mut stderr_bytes)
            .await
            .map_err(|_| "read stderr failed")?;
        assert!(
            stderr_bytes == b"service worker failed\n"
                || stderr_bytes == b"service owner failed\n",
            "supervision did not report a worker/owner failure: {stderr_bytes:?}"
        );
        Ok(())
    })
    .await;
    result.map_err(|_| "worker failure supervision deadline exceeded")?
}
