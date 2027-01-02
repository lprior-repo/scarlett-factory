use super::*;
use discovery::effects;
use reqwest::StatusCode;

#[path = "early_answer.rs"]
mod early_answer;

#[path = "typed_answer.rs"]
mod typed_answer;

async fn drive(db: &ReplayDb, run: Uuid) -> anyhow::Result<()> {
    let pool = PgPool::connect(&db.url()).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&pool)
        .await?;
    let mut driver = owner::Owner::new(
        pool,
        format!("answer-owner-{}", Uuid::new_v4()),
        String::from("answer-machine"),
        owner::StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..8 {
        if driver.tick().await? == 0 {
            let shutdown = tokio_util::sync::CancellationToken::new();
            shutdown.cancel();
            driver.run(shutdown).await?;
            return Ok(());
        }
    }
    anyhow::bail!("owner did not reach an idle turn")
}

fn field<'a>(value: &'a Value, name: &str) -> anyhow::Result<&'a Value> {
    value
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("missing {name}"))
}

fn single<'a>(report: &'a Value, name: &str) -> anyhow::Result<&'a Value> {
    let Some([item]) = field(report, name)?.as_array().map(Vec::as_slice) else {
        anyhow::bail!("expected one entry in {name}");
    };
    Ok(item)
}

fn answer(report: &Value, value: &str) -> anyhow::Result<Value> {
    assert_eq!(field(report, "status")?, "running");
    let question = single(report, "questions")?;
    assert_eq!(field(question, "node")?, "wait");
    assert_eq!(field(question, "question")?, "Mounted flow question");
    let firing = field(question, "firing")?;
    let attempt = field(question, "attempt")?;
    assert_eq!(firing, &json!(1));
    assert_eq!(attempt, &json!(1));
    let execution = field(report, "execution")?;
    Ok(json!({"execution": execution, "firing": firing, "attempt": attempt, "value": value}))
}

fn inbox_count(effects: &Value) -> anyhow::Result<i64> {
    field(effects, "inbox")?
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("invalid inbox count"))
}

async fn post(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    body: &Value,
    expected: StatusCode,
) -> anyhow::Result<()> {
    let response = client
        .post(format!("{base}{path}/answer"))
        .header("origin", base)
        .json(body)
        .send()
        .await?;
    assert_eq!(response.status(), expected, "{path}");
    if expected == StatusCode::ACCEPTED {
        assert_eq!(response.json::<Value>().await?, json!({"queued": true}));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_answer_survives_restart_and_duplicate_delivery() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (first, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let path = format!("/api/flow/{}/runs/{}", runs.project, runs.run);
    drive(&db, runs.run).await?;
    let waiting = execution_report(&client, &base, &path).await?;
    let body = answer(&waiting, "confirmed")?;
    let before = effects(&pool, runs.run).await?;
    post(&client, &base, &path, &body, StatusCode::ACCEPTED).await?;
    let queued = effects(&pool, runs.run).await?;
    assert_eq!(inbox_count(&queued)?, inbox_count(&before)? + 1);
    drop(first);

    let (_second, client, base) = server(&db, &home, None).await?;
    let resumed = execution_report(&client, &base, &path).await?;
    assert_eq!(field(&resumed, "questions")?, &json!([]));
    post(&client, &base, &path, &body, StatusCode::ACCEPTED).await?;
    let conflict = answer(&waiting, "declined")?;
    post(&client, &base, &path, &conflict, StatusCode::CONFLICT).await?;
    assert_eq!(effects(&pool, runs.run).await?, queued);
    drive(&db, runs.run).await?;
    let terminal = execution_report(&client, &base, &path).await?;
    assert_eq!(field(&terminal, "status")?, "success");
    assert_eq!(field(&terminal, "questions")?, &json!([]));
    let outcome = single(&terminal, "outcomes")?;
    assert_eq!(field(outcome, "node")?, "wait");
    assert_eq!(field(outcome, "output")?, "confirmed");
    let finished = effects(&pool, runs.run).await?;
    post(&client, &base, &path, &body, StatusCode::ACCEPTED).await?;
    post(&client, &base, &path, &conflict, StatusCode::CONFLICT).await?;
    assert_eq!(effects(&pool, runs.run).await?, finished);
    pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_concurrent_answers_replay_only_the_winner() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (_server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let path = format!("/api/flow/{}/runs/{}", runs.project, runs.run);
    drive(&db, runs.run).await?;
    let waiting = execution_report(&client, &base, &path).await?;
    let left = answer(&waiting, "confirmed")?;
    let right = answer(&waiting, "declined")?;
    let send = |body: &Value| {
        client
            .post(format!("{base}{path}/answer"))
            .header("origin", base.as_str())
            .json(body)
            .send()
    };
    let (a, b) = tokio::join!(send(&left), send(&right));
    let (a, b) = (a?, b?);
    let (winner, accepted) = match (a.status(), b.status()) {
        (StatusCode::ACCEPTED, StatusCode::CONFLICT) => (left, a),
        (StatusCode::CONFLICT, StatusCode::ACCEPTED) => (right, b),
        statuses => anyhow::bail!("expected exactly one winner: {statuses:?}"),
    };
    assert_eq!(accepted.json::<Value>().await?, json!({"queued": true}));
    drive(&db, runs.run).await?;
    let report = execution_report(&client, &base, &path).await?;
    assert_eq!(field(&report, "status")?, "success");
    let outcome = single(&report, "outcomes")?;
    assert_eq!(field(outcome, "output")?, field(&winner, "value")?);
    let receipts: Vec<(String, bool)> = sqlx::query_as(
        "SELECT dedupe_key, applied_at IS NOT NULL FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key <> 'start'",
    )
    .bind(runs.run)
    .fetch_all(&pool)
    .await?;
    assert_eq!(receipts, vec![(String::from("step:0:1:1"), true)]);
    pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_unsafe_and_oversize_questions_are_not_offered_or_answerable() -> anyhow::Result<()>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (_server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let project = seed(&pool).await?.project;
    for (name, question) in [
        ("oversize", "q".repeat(4097)),
        ("unsafe", String::from("Ready\nnow?")),
    ] {
        let source = format!(
            "nodes:\n  wait:\n    step: ask\n    config:\n      question: {}\n",
            json!(question)
        );
        let run = owner::start_yaml(&pool, &project.to_string(), name, &source, json!({})).await?;
        drive(&db, run).await?;
        hidden_wait(&pool, &client, &base, project, run).await?;
    }
    pool.close().await;
    Ok(())
}

async fn hidden_wait(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    project: Uuid,
    run: Uuid,
) -> anyhow::Result<()> {
    let path = format!("/api/flow/{project}/runs/{run}");
    let report = execution_report(client, base, &path).await?;
    assert_eq!(field(&report, "status")?, "running");
    assert_eq!(field(&report, "questions")?, &json!([]));
    let key: (i32, i64, i32) = sqlx::query_as(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let body = json!({"execution": key.0, "firing": key.1, "attempt": key.2, "value": "confirmed"});
    let before = effects(pool, run).await?;
    post(client, base, &path, &body, StatusCode::CONFLICT).await?;
    assert_eq!(effects(pool, run).await?, before);
    assert_eq!(execution_report(client, base, &path).await?, report);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_wrong_project_answer_has_no_effect() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (_server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let path = format!("/api/flow/{}/runs/{}", runs.project, runs.run);
    drive(&db, runs.run).await?;
    drive(&db, runs.foreign_run).await?;
    let waiting = execution_report(&client, &base, &path).await?;
    let body = answer(&waiting, "confirmed")?;
    let foreign = runs.foreign_project.to_string();
    let other = owner::inspect(&pool, &foreign, runs.foreign_run).await?;
    assert_eq!(answer(&other, "confirmed")?, body);
    let before = effects(&pool, runs.run).await?;
    let foreign_before = effects(&pool, runs.foreign_run).await?;
    for origin in [None, Some("https://example.invalid")] {
        let request = client
            .post(format!("{base}{path}/answer"))
            .header("sec-fetch-site", "same-origin")
            .json(&body);
        let request = match origin {
            Some(origin) => request.header("origin", origin),
            None => request,
        };
        assert_eq!(request.send().await?.status(), StatusCode::UNAUTHORIZED);
    }
    for (project, run) in [
        (runs.other_project, runs.run),
        (runs.foreign_project, runs.foreign_run),
        (runs.project, runs.foreign_run),
        (runs.project, Uuid::new_v4()),
    ] {
        let target = format!("/api/flow/{project}/runs/{run}");
        post(&client, &base, &target, &body, StatusCode::NOT_FOUND).await?;
    }
    assert_eq!(effects(&pool, runs.run).await?, before);
    assert_eq!(effects(&pool, runs.foreign_run).await?, foreign_before);
    assert_eq!(execution_report(&client, &base, &path).await?, waiting);
    assert_eq!(
        owner::inspect(&pool, &foreign, runs.foreign_run).await?,
        other
    );
    post(&client, &base, &path, &body, StatusCode::ACCEPTED).await?;
    pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_stale_and_cancelled_answers_have_no_effect() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (_server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let project = seed(&pool).await?.project;
    let source = "nodes:\n  first: {step: noop, next: {to: wait, restart: true}}\n  wait: {step: ask, config: {question: Mounted flow question}}\n";
    let run = owner::start_yaml(&pool, &project.to_string(), "restart", source, json!({})).await?;
    let path = format!("/api/flow/{project}/runs/{run}");
    drive(&db, run).await?;
    let waiting = execution_report(&client, &base, &path).await?;
    assert_eq!(field(&waiting, "execution")?, &json!(1));
    let body = answer(&waiting, "confirmed")?;
    let before = effects(&pool, run).await?;
    for (name, value) in [("execution", 0), ("firing", 2), ("attempt", 2)] {
        let mut stale = answer(&waiting, "confirmed")?;
        *stale
            .get_mut(name)
            .ok_or_else(|| anyhow::anyhow!("missing {name}"))? = json!(value);
        post(&client, &base, &path, &stale, StatusCode::CONFLICT).await?;
    }
    for value in [String::new(), "é".repeat(2049)] {
        let invalid = answer(&waiting, &value)?;
        post(&client, &base, &path, &invalid, StatusCode::BAD_REQUEST).await?;
    }
    assert_eq!(effects(&pool, run).await?, before);
    assert_eq!(execution_report(&client, &base, &path).await?, waiting);
    let cancel = client
        .post(format!("{base}{path}/cancel"))
        .header("origin", &base)
        .json(&json!({"execution": 1}))
        .send()
        .await?;
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);
    let queued = effects(&pool, run).await?;
    post(&client, &base, &path, &body, StatusCode::CONFLICT).await?;
    assert_eq!(effects(&pool, run).await?, queued);
    discovery::finish_cancel(&pool, run).await?;
    let cancelled = effects(&pool, run).await?;
    post(&client, &base, &path, &body, StatusCode::CONFLICT).await?;
    assert_eq!(effects(&pool, run).await?, cancelled);
    let terminal = execution_report(&client, &base, &path).await?;
    assert_eq!(field(&terminal, "status")?, "cancelled");
    assert_eq!(field(&terminal, "questions")?, &json!([]));
    pool.close().await;
    Ok(())
}
