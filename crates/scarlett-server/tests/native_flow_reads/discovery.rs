use super::*;

async fn page(client: &reqwest::Client, base: &str, path: &str) -> anyhow::Result<Value> {
    let response = request(client, base, path).await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK, "{path}");
    assert_eq!(response.headers()["cache-control"], "no-store");
    Ok(response.json().await?)
}

async fn seed_pages(pool: &PgPool, project: Uuid) -> anyhow::Result<Vec<Uuid>> {
    let source = "nodes: {wait: {step: ask, config: {question: private-list-source}}}\n";
    let mut ids = Vec::new();
    for index in 0..24 {
        let run = owner::start_yaml(
            pool,
            &project.to_string(),
            &format!("page-{index}"),
            source,
            json!({}),
        )
        .await?;
        sqlx::query("UPDATE flow.run SET created_at = '2020-01-01T00:00:00Z'::timestamptz + ($2::bigint * interval '1 second') WHERE run_id = $1")
            .bind(run).bind(i64::from(index / 3)).execute(pool).await?;
        ids.push((index / 3, run));
    }
    ids.sort_unstable_by(|left, right| right.cmp(left));
    Ok(ids.into_iter().map(|(_, run)| run).collect())
}

fn rows(value: &Value) -> anyhow::Result<&Vec<Value>> {
    value["runs"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing runs array"))
}

fn assert_rows(value: &Value, ids: &[Uuid]) -> anyhow::Result<()> {
    let items = rows(value)?;
    assert_eq!(items.len(), ids.len());
    for (item, id) in items.iter().zip(ids) {
        assert_eq!(item["run_id"], id.to_string());
        assert_eq!(item["status"], "running");
        assert_eq!(item["execution"], 0);
        assert_eq!(item["next_seq"], 0);
        assert!(item["created_at"].is_string());
        let object = item
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("invalid run row"))?;
        assert_eq!(object.len(), 5);
        for key in ["run_id", "status", "execution", "next_seq", "created_at"] {
            assert!(object.contains_key(key));
        }
    }
    assert!(!value.to_string().contains("private-list-source"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_run_list_pages_filters_and_isolates() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let ids = seed_pages(&pool, runs.other_project).await?;
    let path = format!("/api/flow/{}/runs", runs.other_project);
    let first = page(&client, &base, &path).await?;
    assert_rows(&first, &ids[..20])?;
    assert_eq!(first["next_cursor"], ids[19].to_string());
    let second = page(&client, &base, &format!("{path}?before={}", ids[19])).await?;
    assert_rows(&second, &ids[20..])?;
    assert!(second["next_cursor"].is_null());
    let filtered = page(
        &client,
        &base,
        &format!("{path}?before={}&status=running", ids[19]),
    )
    .await?;
    assert_eq!(filtered, second);
    let end = page(&client, &base, &format!("{path}?before={}", ids[23])).await?;
    assert!(rows(&end)?.is_empty());
    assert!(end["next_cursor"].is_null());
    for status in ["success", "failed", "halted", "cancelled"] {
        sqlx::query("UPDATE flow.run SET status = $2, finished_at = now() WHERE run_id = $1")
            .bind(ids[23])
            .bind(status)
            .execute(&pool)
            .await?;
        let filtered = page(&client, &base, &format!("{path}?status={status}")).await?;
        assert_eq!(rows(&filtered)?.len(), 1);
        assert_eq!(filtered["runs"][0]["run_id"], ids[23].to_string());
        assert_eq!(filtered["runs"][0]["status"], status);
        assert!(filtered["next_cursor"].is_null());
    }
    for query in [
        "before=bad",
        "before=",
        "status=",
        "status=unknown",
        "unknown=1",
        "status=running&status=success",
        "before=00000000-0000-0000-0000-000000000000&before=00000000-0000-0000-0000-000000000000",
    ] {
        let response = request(&client, &base, &format!("{path}?{query}")).await?;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{query}"
        );
    }
    for cursor in [runs.run, runs.foreign_run, Uuid::new_v4()] {
        missing(&client, &base, &format!("{path}?before={cursor}")).await?;
    }
    missing(
        &client,
        &base,
        &format!("/api/flow/{}/runs", runs.foreign_project),
    )
    .await?;
    missing(
        &client,
        &base,
        &format!("/api/flow/{}/runs", Uuid::new_v4()),
    )
    .await?;
    let own = page(&client, &base, &format!("/api/flow/{}/runs", runs.project)).await?;
    assert_eq!(rows(&own)?.len(), 1);
    assert_eq!(own["runs"][0]["run_id"], runs.run.to_string());
    pool.close().await;
    drop(server);
    Ok(())
}

async fn cancel(
    client: &reqwest::Client,
    base: &str,
    project: Uuid,
    run: Uuid,
    execution: i32,
) -> anyhow::Result<reqwest::Response> {
    Ok(client
        .post(format!("{base}/api/flow/{project}/runs/{run}/cancel"))
        .header("origin", base)
        .json(&json!({"execution": execution}))
        .send()
        .await?)
}

pub(super) async fn effects(pool: &PgPool, run: Uuid) -> anyhow::Result<Value> {
    Ok(sqlx::query_scalar("SELECT jsonb_build_object('inbox', (SELECT count(*) FROM flow.inbox WHERE run_id = $1), 'records', (SELECT count(*) FROM flow.record WHERE run_id = $1), 'steps', (SELECT count(*) FROM flow.step WHERE run_id = $1), 'status', status, 'execution', execution, 'next_seq', next_seq) FROM flow.run WHERE run_id = $1")
        .bind(run).fetch_one(pool).await?)
}

pub(super) async fn finish_cancel(pool: &PgPool, run: Uuid) -> anyhow::Result<()> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = owner::Owner::new(
        pool.to_owned(),
        "cancel-fixture-owner".to_owned(),
        "cancel-fixture-machine".to_owned(),
        owner::StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..8 {
        driver.tick().await?;
        if effects(pool, run).await?["status"] == "cancelled" {
            return Ok(());
        }
    }
    anyhow::bail!("owner did not process queued cancellation")
}

#[tokio::test(flavor = "multi_thread")]
async fn native_cancel_queues_once_and_owner_reaches_terminal() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let before = effects(&pool, runs.run).await?;
    for origin in [None, Some("https://example.invalid")] {
        let request = client
            .post(format!(
                "{base}/api/flow/{}/runs/{}/cancel",
                runs.project, runs.run
            ))
            .header("sec-fetch-site", "same-origin")
            .json(&json!({"execution": 0}));
        let request = match origin {
            Some(origin) => request.header("origin", origin),
            None => request,
        };
        assert_eq!(
            request.send().await?.status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        cancel(&client, &base, runs.project, runs.run, 1)
            .await?
            .status(),
        reqwest::StatusCode::CONFLICT
    );
    for (project, run) in [
        (runs.other_project, runs.run),
        (runs.foreign_project, runs.foreign_run),
        (runs.project, Uuid::new_v4()),
    ] {
        assert_eq!(
            cancel(&client, &base, project, run, 0).await?.status(),
            reqwest::StatusCode::NOT_FOUND
        );
    }
    assert_eq!(effects(&pool, runs.run).await?, before);
    let accepted = cancel(&client, &base, runs.project, runs.run, 0).await?;
    assert_eq!(accepted.status(), reqwest::StatusCode::ACCEPTED);
    assert_eq!(accepted.json::<Value>().await?, json!({"queued": true}));
    let queued = effects(&pool, runs.run).await?;
    assert_eq!(queued["status"], "running");
    assert_eq!(
        queued["inbox"].as_i64(),
        before["inbox"].as_i64().map(|count| count + 1)
    );
    assert_eq!(
        cancel(&client, &base, runs.project, runs.run, 0)
            .await?
            .status(),
        reqwest::StatusCode::CONFLICT
    );
    assert_eq!(effects(&pool, runs.run).await?, queued);
    finish_cancel(&pool, runs.run).await?;
    let terminal = effects(&pool, runs.run).await?;
    assert_eq!(
        cancel(&client, &base, runs.project, runs.run, 0)
            .await?
            .status(),
        reqwest::StatusCode::CONFLICT
    );
    assert_eq!(effects(&pool, runs.run).await?, terminal);
    let report = execution_report(
        &client,
        &base,
        &format!("/api/flow/{}/runs/{}", runs.project, runs.run),
    )
    .await?;
    assert_eq!(report["status"], "cancelled");
    pool.close().await;
    drop(server);
    Ok(())
}
