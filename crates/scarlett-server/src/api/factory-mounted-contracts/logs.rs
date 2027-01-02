use super::*;

#[tokio::test]
async fn review_log_appears_on_the_advertised_transport() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let project = "a1000000-0000-4000-8000-000000000001";
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Verification', now(), now())")
        .bind(project)
        .execute(&fx.pool)
        .await?;
    super::super::observability_store::record_review_for(
        &fx.pool,
        project.parse()?,
        "local",
        "local",
        chrono::Utc::now(),
        &json!({"approved":true}),
    )
    .await?;
    let (status, discovery) = send(&router, Method::GET, "/api/logs/transports", None).await?;
    assert_eq!(status, StatusCode::OK);
    let transport = discovery["transports"][0]
        .as_str()
        .ok_or("missing transport")?;
    let path = format!(
        "/api/logs?transportId={transport}&logLevel=info&filters=entityId:verified-factory"
    );
    let (status, _, result) = raw_project(&router, Method::GET, &path, Some(project), None).await?;
    let result: Value = serde_json::from_slice(&result)?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    assert_eq!(result["logs"][0]["msg"], "Verification approved");
    assert_eq!(result["logs"][0]["name"], "scarlett");
    assert_eq!(result["logs"][0]["pid"], std::process::id());
    chrono::DateTime::parse_from_rfc3339(
        result["logs"][0]["time"]
            .as_str()
            .ok_or("missing log time")?,
    )?;
    for (suffix, field) in [
        ("", "transportId"),
        ("?transportId=postgres&logLevel=oops", "logLevel"),
        ("?transportId=postgres&fromDate=no", "fromDate"),
        ("?transportId=postgres&page=-1", "page"),
        (
            "?transportId=postgres&perPage=9223372036854775807",
            "perPage",
        ),
    ] {
        let (status, _, error) = raw_project(
            &router,
            Method::GET,
            &format!("/api/logs{suffix}"),
            Some(project),
            None,
        )
        .await?;
        let error: Value = serde_json::from_slice(&error)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["issues"][0]["field"], field);
    }
    Ok(())
}

#[tokio::test]
async fn disabled_log_scope_precedes_query_validation_and_empty_results() -> TestResult {
    let fx = fixture().await?;
    let router = router_without_local_store(&fx);
    let project = "a1000000-0000-4000-8000-000000000001";
    let foreign = "e5000000-0000-4000-8000-000000000005";
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Logs', now(), now())")
        .bind(project)
        .execute(&fx.pool)
        .await?;
    for path in [
        "/api/logs?transportId=postgres&logLevel=invalid",
        "/api/logs?transportId=other&filters=no-match",
    ] {
        for (selected, expected, code) in [
            (None, StatusCode::BAD_REQUEST, "project_required"),
            (Some(foreign), StatusCode::NOT_FOUND, "project_not_found"),
        ] {
            let (status, _, body) = raw_project(&router, Method::GET, path, selected, None).await?;
            assert_eq!(status, expected, "{body:?}");
            let body: Value = serde_json::from_slice(&body)?;
            assert_eq!(body["code"], code);
        }
    }
    let (status, _, body) = raw_project(
        &router,
        Method::GET,
        "/api/logs?transportId=postgres&logLevel=invalid",
        Some(project),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    let (status, _, body) = raw_project(
        &router,
        Method::GET,
        "/api/logs?transportId=other&filters=no-match",
        Some(project),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(body["logs"], json!([]));
    assert_eq!(body["total"], 0);
    Ok(())
}

#[tokio::test]
async fn log_run_filters_and_scope_are_applied_before_pagination() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let project = "a1000000-0000-4000-8000-000000000001";
    let foreign = "b2000000-0000-4000-8000-000000000002";
    for project in [project, foreign] {
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Logs', now(), now())",
        )
        .bind(project)
        .execute(&fx.pool)
        .await?;
    }
    for (i, run, owner) in [
        (1, "a:b", project),
        (2, "a:b", project),
        (3, "a:b", foreign),
        (4, "other", project),
    ] {
        let time = format!("2025-01-0{i}T00:00:00Z");
        let payload = json!({"runId":run,"level":"warn","tag":"task:completed","message":format!("event-{i}"),"timestamp":time});
        sqlx::query(
            "INSERT INTO scarlett_observability_events(kind,id,payload,timestamp,project_id) VALUES('log',$1,$2,$3::text::timestamptz,$4::uuid)",
        )
        .bind(i.to_string())
        .bind(payload)
        .bind(time)
        .bind(owner)
        .execute(&fx.pool)
        .await?;
    }
    let path = "/api/logs/a%3Ab?transportId=postgres&filters=tag:task%3Acompleted&filters=level:warn&perPage=1";
    for (page, msg, more) in [(1, "event-2", true), (2, "event-1", false)] {
        let (status, _, result) = raw_project(
            &router,
            Method::GET,
            &format!("{path}&page={page}"),
            Some(project),
            None,
        )
        .await?;
        let result: Value = serde_json::from_slice(&result)?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 2, "{result}");
        assert_eq!(result["logs"][0]["msg"], msg);
        assert_eq!(result["hasMore"], more);
    }
    for suffix in [
        "filters=runId:other",
        "fromDate=2025-01-03",
        "toDate=2024-12-31",
        "logLevel=info",
        "filters=tag:other",
    ] {
        let (status, _, result) = raw_project(
            &router,
            Method::GET,
            &format!("{path}&{suffix}"),
            Some(project),
            None,
        )
        .await?;
        let result: Value = serde_json::from_slice(&result)?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 0, "{suffix}: {result}");
        assert_eq!(result["logs"], json!([]));
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn native_rejected_review_log_never_exposes_certificate_details() -> TestResult<()> {
    use std::os::unix::fs::PermissionsExt as _;

    const CHILD: &str = "SCARLETT_VERIFICATION_LOG_TEST_CHILD";
    const NAME: &str = "native_rejected_review_log_never_exposes_certificate_details";
    const FINDING_CANARY: &str = "native-review-finding-canary-73f01";
    const PATH_CANARY: &str = "/private/release-proof/native-review-canary.rs";
    if std::env::var(CHILD).as_deref() != Ok("run") {
        let temp = tempfile::tempdir()?;
        let cli = temp.path().join("verification-cli");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(workspace.join("crates/engine"))?;
        std::fs::write(workspace.join("crates/engine/Cargo.toml"), "")?;
        let certificate = rejected_review_certificate(FINDING_CANARY, PATH_CANARY);
        std::fs::write(
            &cli,
            format!(
                "#!/bin/sh\nprintf '%s' '{}'\nexit 1\n",
                serde_json::to_string(&certificate)?
            ),
        )?;
        let mut permissions = std::fs::metadata(&cli)?.permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&cli, permissions)?;
        let executable = std::env::current_exe()?;
        let exact = format!("units::factory_mounted_contracts::logs::{NAME}");
        let output = tokio::time::timeout(
            Duration::from_secs(120),
            tokio::process::Command::new(&executable)
                .args(["--exact", exact.as_str(), "--nocapture"])
                .env_clear()
                .env("PATH", std::env::var_os("PATH").ok_or("missing PATH")?)
                .env("HOME", temp.path())
                .env("SCARLETT_SKIP_DOTENV", "true")
                .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
                .env("SCARLETT_VERIFICATION_CLI", &cli)
                .env("SCARLETT_VERIFICATION_ROOT", &workspace)
                .env(CHILD, "run")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "child test failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }

    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let project = "a1000000-0000-4000-8000-000000000001";
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Verification', now(), now())")
        .bind(project)
        .execute(&fx.pool)
        .await?;
    let (status, _, review) = raw_project(
        &router,
        Method::POST,
        "/web/verification/review",
        Some(project),
        None,
    )
    .await?;
    let review: Value = serde_json::from_slice(&review)?;
    assert_eq!(status, StatusCode::OK, "{review}");
    assert_eq!(review["certificate"]["approved"], false);
    assert_eq!(review["certificate"]["critical_count"], 1);
    assert_eq!(
        review["certificate"]["verdicts"][0]["findings"][0]["message"],
        FINDING_CANARY
    );
    assert_eq!(
        review["certificate"]["remediation_tickets"][0]["file"],
        PATH_CANARY
    );

    let (status, discovery) = send(&router, Method::GET, "/api/logs/transports", None).await?;
    assert_eq!(status, StatusCode::OK, "{discovery}");
    assert_eq!(discovery["transports"], json!(["postgres"]));
    let path = "/api/logs?transportId=postgres&logLevel=info&filters=entityId:verified-factory";
    let (status, _, logs) = raw_project(&router, Method::GET, path, Some(project), None).await?;
    let logs: Value = serde_json::from_slice(&logs)?;
    assert_eq!(status, StatusCode::OK, "{logs}");
    assert_eq!(logs["total"], 1);
    assert_eq!(logs["logs"].as_array().map(Vec::len), Some(1));
    assert_eq!(logs["logs"][0]["msg"], "Verification rejected");
    assert_eq!(logs["logs"][0]["name"], "scarlett");
    assert_eq!(logs["logs"][0]["entityId"], "verified-factory");
    assert!(logs["logs"][0]["time"].as_str().is_some());
    let logs_json = serde_json::to_string(&logs)?;
    assert!(!logs_json.contains(FINDING_CANARY));
    assert!(!logs_json.contains(PATH_CANARY));
    let scoped: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_observability_events WHERE project_id = $1::uuid",
    )
    .bind(project)
    .fetch_one(&fx.pool)
    .await?;
    let unscoped: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_observability_events WHERE project_id IS NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(scoped, 3);
    assert_eq!(unscoped, 0);
    Ok(())
}

fn rejected_review_certificate(finding: &str, path: &str) -> Value {
    let roles = [
        "SpecFidelityReviewer",
        "ProofIntegrityAuditor",
        "DeterminismPurityValidator",
        "BareMetalPerfReviewer",
        "SecurityRbacReviewer",
        "ProtocolFuzzValidator",
        "MutationTestAuditor",
        "ChaosCoverageReviewer",
        "ToolchainBuildValidator",
    ];
    let verdicts: Vec<Value> = roles
        .iter()
        .map(|role| {
            let findings = if *role == "SpecFidelityReviewer" {
                json!([{
                    "severity":"Critical",
                    "message":finding,
                    "file":path,
                    "remediation":"Keep review details out of telemetry",
                }])
            } else {
                json!([])
            };
            json!({
                "reviewer":role,
                "approved":false,
                "llm_audited":true,
                "cross_model_isolated":true,
                "findings":findings,
            })
        })
        .collect();
    json!({
        "issued_by":"ReleaseQuorumJudge",
        "approved":false,
        "unanimous_required":true,
        "evidence_complete":true,
        "reviewers_approved":0,
        "reviewers_total":9,
        "critical_count":1,
        "high_count":0,
        "workspace_fnv1a_digest":"native-log-fixture-digest",
        "verdicts":verdicts,
        "remediation_tickets":[{
            "severity":"Critical",
            "file":path,
            "summary":finding,
        }],
    })
}
