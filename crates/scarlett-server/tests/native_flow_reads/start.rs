use super::*;

const SOURCE: &str = include_str!("../../../scarlett-flow/examples/structured.yaml");

async fn submit(
    client: &reqwest::Client,
    base: &str,
    project: Uuid,
    body: &Value,
) -> anyhow::Result<reqwest::Response> {
    Ok(client
        .post(format!("{base}/api/flow/{project}/runs"))
        .header("origin", base)
        .json(body)
        .send()
        .await?)
}

async fn counts(pool: &PgPool) -> anyhow::Result<Value> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'graphs', (SELECT count(*) FROM flow.graph),
            'runs', (SELECT count(*) FROM flow.run),
            'inbox', (SELECT count(*) FROM flow.inbox),
            'steps', (SELECT count(*) FROM flow.step),
            'records', (SELECT count(*) FROM flow.record))",
    )
    .fetch_one(pool)
    .await?)
}

async fn accepted(response: reqwest::Response) -> anyhow::Result<Uuid> {
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let body: Value = response.json().await?;
    assert_eq!(body.as_object().map(|object| object.len()), Some(1));
    let run = body["run_id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing run UUID"))?;
    Ok(Uuid::parse_str(run)?)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_start_is_approved_pinned_idempotent_and_scoped() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let request_id = Uuid::new_v4();
    let body = json!({"source": SOURCE, "request_id": request_id, "approved": true});
    let before = counts(&pool).await?;
    let run = accepted(submit(&client, &base, runs.project, &body).await?).await?;
    let after = counts(&pool).await?;
    for field in ["graphs", "runs", "inbox"] {
        assert_eq!(
            after[field].as_i64(),
            before[field].as_i64().map(|count| count + 1)
        );
    }
    for field in ["steps", "records"] {
        assert_eq!(after[field], before[field]);
    }
    let pinned: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('project', r.project_id, 'execution', r.execution,
            'status', r.status, 'next_seq', r.next_seq, 'source', g.source,
            'digest_bytes', octet_length(r.graph_digest), 'graph_bytes', octet_length(g.body),
            'inbox', (SELECT count(*) FROM flow.inbox WHERE run_id = r.run_id),
            'start', (SELECT count(*) FROM flow.inbox WHERE run_id = r.run_id AND dedupe_key = 'start' AND applied_at IS NULL))
         FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = $1",
    ).bind(run).fetch_one(&pool).await?;
    assert_eq!(pinned["project"], runs.project.to_string());
    assert_eq!(pinned["execution"], 0);
    assert_eq!(pinned["next_seq"], 0);
    assert_eq!(pinned["status"], "running");
    assert_eq!(pinned["source"], SOURCE);
    assert_eq!(pinned["digest_bytes"], 32);
    assert!(pinned["graph_bytes"].as_i64().is_some_and(|size| size > 0));
    assert_eq!(pinned["inbox"], 1);
    assert_eq!(pinned["start"], 1);
    assert_eq!(
        accepted(submit(&client, &base, runs.project, &body).await?).await?,
        run
    );
    assert_eq!(counts(&pool).await?, after);
    let changed = json!({"source": SOURCE.replace("value: '20'", "value: '21'"), "request_id": request_id, "approved": true});
    assert_eq!(
        submit(&client, &base, runs.project, &changed)
            .await?
            .status(),
        reqwest::StatusCode::CONFLICT
    );
    assert_eq!(counts(&pool).await?, after);
    rejections(&client, &base, &pool, &runs).await?;
    pool.close().await;
    drop(server);
    Ok(())
}

async fn diagnostic_message(response: reqwest::Response) -> anyhow::Result<String> {
    assert_eq!(response.status(), reqwest::StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await?;
    assert_eq!(body.as_object().map(|object| object.len()), Some(1));
    let message = body["error"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("expected a source diagnostic"))?;
    assert!(!message.trim().is_empty());
    Ok(message.to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_start_non_noop_reports_noop_without_echoing_input() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let before = counts(&pool).await?;
    for source in [
        "nodes: {private_node: {step: model, config: {model: auto, prompt: forbidden}}}\n",
        "nodes: {private_node: {step: process, config: {command: forbidden}}}\n",
    ] {
        let body = json!({"source": source, "request_id": Uuid::new_v4(), "approved": true});
        let message = diagnostic_message(submit(&client, &base, runs.project, &body).await?).await?;
        assert!(message.contains("noop"), "diagnostic must mention noop: {message}");
        for leak in ["private_node", "private_", "forbidden", "model", "process", "auto", "command", "prompt"] {
            assert!(!message.contains(leak), "diagnostic echoed input {leak}: {message}");
        }
        assert_eq!(counts(&pool).await?, before);
    }
    pool.close().await;
    drop(server);
    Ok(())
}

async fn rejections(
    client: &reqwest::Client,
    base: &str,
    pool: &PgPool,
    runs: &Runs,
) -> anyhow::Result<()> {
    let before = counts(pool).await?;
    for (source, expected) in [
        ("nodes: [", ""),
        (preview::UNKNOWN_KEY, "line 2, column "),
        (
            "nodes: {private_node: {step: model, config: {model: auto, prompt: forbidden}}}\n",
            "noop",
        ),
        (
            "nodes: {private_node: {step: process, config: {command: forbidden}}}\n",
            "noop",
        ),
    ] {
        let body = json!({"source": source, "request_id": Uuid::new_v4(), "approved": true});
        let response = submit(client, base, runs.project, &body).await?;
        preview::diagnostic(response, expected).await?;
        assert_eq!(counts(pool).await?, before);
    }
    let denied = json!({"source": SOURCE, "request_id": Uuid::new_v4(), "approved": false});
    assert_eq!(
        submit(client, base, runs.project, &denied).await?.status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    let body = json!({"source": SOURCE, "request_id": Uuid::new_v4(), "approved": true});
    for project in [runs.foreign_project, Uuid::new_v4()] {
        assert_eq!(
            submit(client, base, project, &body).await?.status(),
            reqwest::StatusCode::NOT_FOUND
        );
    }
    for origin in [None, Some("https://example.invalid")] {
        let request = client
            .post(format!("{base}/api/flow/{}/runs", runs.project))
            .header("sec-fetch-site", "same-origin")
            .json(&body);
        let request = match origin {
            Some(origin) => request.header("origin", origin),
            None => request,
        };
        assert_eq!(
            request.send().await?.status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(counts(pool).await?, before);
    Ok(())
}
