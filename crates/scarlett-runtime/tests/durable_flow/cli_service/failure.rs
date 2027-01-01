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
    timeout(DEADLINE, async {
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let mut lines = BufReader::new(stdout.take(4096)).lines();
        let ready = lines
            .next_line()
            .await
            .map_err(|_| "read readiness failed")?
            .ok_or("missing readiness")?;
        let ready: Value = serde_json::from_str(&ready).map_err(|_| "invalid readiness JSON")?;
        assert_eq!(ready.get("ready"), Some(&json!(true)));

        // Even an idle worker filters candidates by local_lease on every poll.
        sqlx::query("ALTER TABLE flow.step RENAME COLUMN local_lease TO unavailable_lease")
            .execute(&db.pool)
            .await
            .map_err(|_| "disable worker polling failed")?;
        let output = child.wait_with_output().await.map_err(|_| "wait failed")?;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr == b"service worker failed\n");
        assert!(
            lines
                .next_line()
                .await
                .map_err(|_| "read EOF failed")?
                .is_none()
        );
        Ok(())
    })
    .await
    .map_err(|_| "worker failure supervision deadline exceeded")?
}
