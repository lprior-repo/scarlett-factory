use super::*;

pub(super) fn curl_post_json(
    base: &str,
    route: &str,
    ca: &Path,
    identity: Option<(&Path, &Path)>,
    body: &[u8],
) -> TestResult<CurlResponse> {
    let output = tempfile::NamedTempFile::new()?;
    let mut command = Command::new("curl");
    command.args([
        "--silent",
        "--show-error",
        "--noproxy",
        "*",
        "--http1.1",
        "--max-time",
        "5",
        "--cacert",
    ]);
    command.arg(ca);
    if let Some((cert, key)) = identity {
        command.arg("--cert").arg(cert).arg("--key").arg(key);
    }
    let mut child = command
        .args([
            "--request",
            "POST",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ])
        .arg("--output")
        .arg(output.path())
        .arg("--write-out")
        .arg("%{http_code}\\n%{content_type}")
        .arg(format!("{base}{route}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    use std::io::Write;
    child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("curl stdin was not piped"))?
        .write_all(body)?;
    let result = child.wait_with_output()?;
    let response_metadata = String::from_utf8_lossy(&result.stdout);
    let (status, content_type) = response_metadata
        .split_once('\n')
        .ok_or_else(|| io::Error::other("curl omitted HTTP response metadata"))?;
    Ok(CurlResponse {
        status: status.trim().to_owned(),
        content_type: content_type.trim().to_owned(),
        body: fs::read(output.path())?,
        success: result.status.success(),
    })
}

pub(super) fn run_worker_renew(
    gateway: &Gateway,
    files: &Certificates,
    cert: &Path,
    key: &Path,
    worker_id: &str,
    work_id: &str,
    repo_id: &str,
    reservation_id: &str,
    generation: i64,
    provider_run_id: &str,
) -> TestResult<Output> {
    let generation = generation.to_string();
    Ok(Command::new(env!("CARGO_BIN_EXE_worker-renew"))
        .env_clear()
        .args([
            gateway.url.as_str(),
            path(&files.ca),
            path(cert),
            path(key),
            worker_id,
            work_id,
            repo_id,
            reservation_id,
            &generation,
            provider_run_id,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?)
}

pub(super) fn assert_renewal_refused(output: Output) {
    assert!(
        !output.status.success(),
        "worker-renew unexpectedly succeeded"
    );
}

pub(super) struct RenewalContext {
    pub(super) gateway: Gateway,
    pub(super) valid_request: Vec<u8>,
}

pub(super) async fn exercise(
    database: &Database,
    database_url: &str,
    manifest: &[u8],
    artifact_root: &Path,
    files: &Certificates,
    worker_id: &str,
    work_id: &str,
    repo_id: &str,
    reservation_id: &str,
    generation: i64,
) -> TestResult<RenewalContext> {
    let started_at_ms: i64 = sqlx::query_scalar(
        "SELECT started_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    let original_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    let now_ms: i64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(&database.pool)
            .await?;
    let shortened_expiry = now_ms + 10_000;
    assert!(shortened_expiry < original_expiry);
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = $2 WHERE reservation_id = $1")
        .bind(reservation_id)
        .bind(shortened_expiry)
        .execute(&database.pool)
        .await?;
    let renewal_deadline = now_ms + 25_000;
    let mut renewal_manifest: Value = serde_json::from_slice(manifest)?;
    renewal_manifest[0]["renewal"] = serde_json::json!({
        "provider_run_id": "provider-run-gateway",
        "not_after_ms": renewal_deadline,
    });
    let renewal_manifest = serde_json::to_vec(&renewal_manifest)?;
    let renewal_gateway =
        Gateway::start(database_url, &renewal_manifest, artifact_root, files).await?;
    let renewal_identity = Some((files.worker_cert.as_path(), files.worker_key.as_path()));
    let malformed_requests = [
        (serde_json::json!({}), "422"),
        (
            serde_json::json!({
                "worker_id": worker_id,
                "work_id": work_id,
                "repo_id": repo_id,
                "reservation_id": reservation_id,
                "generation": "not-an-integer",
                "provider_run_id": "provider-run-gateway",
            }),
            "422",
        ),
        (
            serde_json::json!({
                "worker_id": worker_id,
                "work_id": work_id,
                "repo_id": repo_id,
                "reservation_id": reservation_id,
                "generation": generation,
                "provider_run_id": "provider-run-gateway",
                "unexpected": true,
            }),
            "422",
        ),
    ];
    for (malformed, expected_status) in malformed_requests {
        let response = curl_post_json(
            &renewal_gateway.url,
            "/v1/lease/renew",
            &files.ca,
            renewal_identity,
            &serde_json::to_vec(&malformed)?,
        )?;
        assert_http_status(response, expected_status);
        let unchanged_expiry: i64 = sqlx::query_scalar(
            "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
        )
        .bind(reservation_id)
        .fetch_one(&database.pool)
        .await?;
        assert_eq!(unchanged_expiry, shortened_expiry);
    }
    let malformed_json = curl_post_json(
        &renewal_gateway.url,
        "/v1/lease/renew",
        &files.ca,
        renewal_identity,
        b"{",
    )?;
    assert_http_status(malformed_json, "400");
    let unchanged_after_syntax_error: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(unchanged_after_syntax_error, shortened_expiry);

    let cli_renewal = run_worker_renew(
        &renewal_gateway,
        files,
        &files.worker_cert,
        &files.worker_key,
        worker_id,
        work_id,
        repo_id,
        reservation_id,
        generation,
        "provider-run-gateway",
    )?;
    assert!(
        cli_renewal.status.success(),
        "worker-renew failed: {}",
        String::from_utf8_lossy(&cli_renewal.stderr)
    );
    let cli_renewal_json: Value = serde_json::from_slice(&cli_renewal.stdout)?;
    assert_eq!(
        cli_renewal_json.as_object().map(|fields| fields.len()),
        Some(1)
    );
    assert_eq!(
        cli_renewal_json["lease_expires_at_ms"].as_i64(),
        Some(renewal_deadline)
    );
    let cli_persisted_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(cli_persisted_expiry, renewal_deadline);
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = $2 WHERE reservation_id = $1")
        .bind(reservation_id)
        .bind(shortened_expiry)
        .execute(&database.pool)
        .await?;
    let valid_request = serde_json::to_vec(&serde_json::json!({
        "worker_id": worker_id,
        "work_id": work_id,
        "repo_id": repo_id,
        "reservation_id": reservation_id,
        "generation": generation,
        "provider_run_id": "provider-run-gateway",
    }))?;
    let wire_success = curl_post_json(
        &renewal_gateway.url,
        "/v1/lease/renew",
        &files.ca,
        renewal_identity,
        &valid_request,
    )?;
    assert!(
        wire_success.success,
        "renewal HTTP request failed before an HTTP response"
    );
    assert_eq!(wire_success.status, "200");
    assert!(wire_success.content_type.starts_with("application/json"));
    let wire_success: Value = serde_json::from_slice(&wire_success.body)?;
    assert_eq!(wire_success.as_object().map(|fields| fields.len()), Some(1));
    assert_eq!(
        wire_success["lease_expires_at_ms"].as_i64(),
        Some(renewal_deadline)
    );
    let wire_persisted_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(wire_persisted_expiry, renewal_deadline);
    assert!(
        wire_success["lease_expires_at_ms"]
            .as_i64()
            .is_some_and(|expiry| expiry <= renewal_deadline)
    );

    let renewed = run_worker_renew(
        &renewal_gateway,
        files,
        &files.worker_cert,
        &files.worker_key,
        worker_id,
        work_id,
        repo_id,
        reservation_id,
        generation,
        "provider-run-gateway",
    )?;
    assert!(
        renewed.status.success(),
        "worker-renew failed: {}",
        String::from_utf8_lossy(&renewed.stderr)
    );
    let renewed_json: Value = serde_json::from_slice(&renewed.stdout)?;
    assert_eq!(renewed_json.as_object().map(|fields| fields.len()), Some(1));
    assert_eq!(
        renewed_json["lease_expires_at_ms"].as_i64(),
        Some(renewal_deadline)
    );
    let persisted_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(persisted_expiry, renewal_deadline);

    let shorter_deadline = renewal_deadline - 1;
    let mut shorter_manifest: Value = serde_json::from_slice(manifest)?;
    shorter_manifest[0]["renewal"] = serde_json::json!({
        "provider_run_id": "provider-run-gateway",
        "not_after_ms": shorter_deadline,
    });
    let shorter_manifest = serde_json::to_vec(&shorter_manifest)?;
    let shorter_gateway =
        Gateway::start(database_url, &shorter_manifest, artifact_root, files).await?;
    let refused_shorter = run_worker_renew(
        &shorter_gateway,
        files,
        &files.worker_cert,
        &files.worker_key,
        worker_id,
        work_id,
        repo_id,
        reservation_id,
        generation,
        "provider-run-gateway",
    )?;
    assert_renewal_refused(refused_shorter);
    let unchanged_shorter_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(unchanged_shorter_expiry, renewal_deadline);

    let default_lease_ms = scarlett_runtime::pg::fleet::DEFAULT_LEASE_MS;
    let long_deadline = started_at_ms + 3_600_000;
    let mut long_manifest: Value = serde_json::from_slice(manifest)?;
    long_manifest[0]["renewal"] = serde_json::json!({
        "provider_run_id": "provider-run-gateway",
        "not_after_ms": long_deadline,
    });
    let long_manifest = serde_json::to_vec(&long_manifest)?;
    let long_gateway = Gateway::start(database_url, &long_manifest, artifact_root, files).await?;
    let current_db_now_ms: i64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(&database.pool)
            .await?;
    let long_expiry = current_db_now_ms + 40_000;
    assert!(long_expiry > current_db_now_ms + default_lease_ms);
    assert!(long_expiry < long_deadline);
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = $2 WHERE reservation_id = $1")
        .bind(reservation_id)
        .bind(long_expiry)
        .execute(&database.pool)
        .await?;
    let not_shortened = run_worker_renew(
        &long_gateway,
        files,
        &files.worker_cert,
        &files.worker_key,
        worker_id,
        work_id,
        repo_id,
        reservation_id,
        generation,
        "provider-run-gateway",
    )?;
    assert!(
        not_shortened.status.success(),
        "worker-renew rejected a live expiry within delegated authority: {}",
        String::from_utf8_lossy(&not_shortened.stderr)
    );
    let not_shortened_json: Value = serde_json::from_slice(&not_shortened.stdout)?;
    assert_eq!(
        not_shortened_json["lease_expires_at_ms"].as_i64(),
        Some(long_expiry)
    );
    let unchanged_long_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(unchanged_long_expiry, long_expiry);
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = $2 WHERE reservation_id = $1")
        .bind(reservation_id)
        .bind(renewal_deadline)
        .execute(&database.pool)
        .await?;

    for (
        cert,
        key,
        requested_worker,
        requested_work,
        requested_repo,
        requested_reservation,
        requested_generation,
        provider_run_id,
    ) in [
        (
            files.unlisted_cert.as_path(),
            files.unlisted_key.as_path(),
            worker_id,
            work_id,
            repo_id,
            reservation_id,
            generation,
            "provider-run-gateway",
        ),
        (
            files.worker_cert.as_path(),
            files.worker_key.as_path(),
            worker_id,
            work_id,
            repo_id,
            reservation_id,
            generation + 1,
            "provider-run-gateway",
        ),
        (
            files.worker_cert.as_path(),
            files.worker_key.as_path(),
            worker_id,
            work_id,
            repo_id,
            reservation_id,
            generation,
            "wrong-provider-run",
        ),
    ] {
        let rejected_request = serde_json::to_vec(&serde_json::json!({
            "worker_id": requested_worker,
            "work_id": requested_work,
            "repo_id": requested_repo,
            "reservation_id": requested_reservation,
            "generation": requested_generation,
            "provider_run_id": provider_run_id,
        }))?;
        let rejected_wire = curl_post_json(
            &renewal_gateway.url,
            "/v1/lease/renew",
            &files.ca,
            Some((cert, key)),
            &rejected_request,
        )?;
        assert_http_refused(rejected_wire);
        assert_renewal_refused(run_worker_renew(
            &renewal_gateway,
            files,
            cert,
            key,
            requested_worker,
            requested_work,
            requested_repo,
            requested_reservation,
            requested_generation,
            provider_run_id,
        )?);
        let unchanged: i64 = sqlx::query_scalar(
            "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
        )
        .bind(reservation_id)
        .fetch_one(&database.pool)
        .await?;
        assert_eq!(unchanged, renewal_deadline);
    }

    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = 0 WHERE reservation_id = $1")
        .bind(reservation_id)
        .execute(&database.pool)
        .await?;
    assert_http_refused(curl_post_json(
        &renewal_gateway.url,
        "/v1/lease/renew",
        &files.ca,
        renewal_identity,
        &valid_request,
    )?);
    assert_renewal_refused(run_worker_renew(
        &renewal_gateway,
        files,
        &files.worker_cert,
        &files.worker_key,
        worker_id,
        work_id,
        repo_id,
        reservation_id,
        generation,
        "provider-run-gateway",
    )?);
    let expired_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(expired_expiry, 0);
    let expired_status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(expired_status, "running");
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = $2 WHERE reservation_id = $1")
        .bind(reservation_id)
        .bind(renewal_deadline)
        .execute(&database.pool)
        .await?;

    sqlx::query("UPDATE public.scarlett_fleet_reservations SET generation = generation + 1 WHERE reservation_id = $1")
        .bind(reservation_id)
        .execute(&database.pool)
        .await?;
    assert_http_refused(curl_post_json(
        &renewal_gateway.url,
        "/v1/lease/renew",
        &files.ca,
        renewal_identity,
        &valid_request,
    )?);
    assert_renewal_refused(run_worker_renew(
        &renewal_gateway,
        files,
        &files.worker_cert,
        &files.worker_key,
        worker_id,
        work_id,
        repo_id,
        reservation_id,
        generation,
        "provider-run-gateway",
    )?);
    let replaced_expiry: i64 = sqlx::query_scalar(
        "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(replaced_expiry, renewal_deadline);
    let replaced_generation: i64 = sqlx::query_scalar(
        "SELECT generation FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
    )
    .bind(reservation_id)
    .fetch_one(&database.pool)
    .await?;
    assert_eq!(replaced_generation, generation + 1);
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET generation = $2, lease_expires_at_ms = $3 WHERE reservation_id = $1")
        .bind(reservation_id)
        .bind(generation)
        .bind(original_expiry)
        .execute(&database.pool)
        .await?;
    Ok(RenewalContext {
        gateway: renewal_gateway,
        valid_request,
    })
}
