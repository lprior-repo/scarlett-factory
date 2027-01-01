use super::*;
use anyhow::Context as _;
use tokio_util::sync::CancellationToken;

const ASK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../scarlett-flow/examples/question.yaml"
));
const ANSWER: &str = "Release 27 blue";

async fn inspect_run(
    browser: &Browser<'_>,
    base: &str,
    project: Uuid,
    run: Uuid,
) -> anyhow::Result<()> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &project.to_string())
        .await?;
    browser.fill("#native-run-id", &run.to_string()).await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &run.to_string())
        .await
}

async fn answers(pool: &PgPool, run: Uuid) -> anyhow::Result<i64> {
    // Only the first firing is the human question; finish may also enqueue a step result.
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:0:1:%'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?)
}

async fn wait_for_report(
    pool: &PgPool,
    project: Uuid,
    run: Uuid,
    status: &str,
) -> anyhow::Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(45);
    let project = project.to_string();
    for _ in 0..450 {
        let report = owner::inspect(pool, &project, run).await?;
        let current = report
            .get("status")
            .and_then(Value::as_str)
            .context("missing run status")?;
        if current == status
            && (status == "success"
                || report.pointer("/questions/0/node").and_then(Value::as_str) == Some("review"))
        {
            return Ok(report);
        }
        anyhow::ensure!(current == "running", "unexpected run status: {current}");
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    anyhow::bail!("production owner did not reach {status}")
}

fn assert_outcomes(value: &Value) -> anyhow::Result<()> {
    let outcomes = value.as_array().context("missing question outcomes")?;
    assert_eq!(outcomes.len(), 2);
    for (outcome, node) in outcomes.iter().zip(["review", "result"]) {
        assert_eq!(outcome["node"], node);
        assert_eq!(outcome["status"], "success");
        assert_eq!(outcome["attempts"], 1);
        assert_eq!(outcome["output"], ANSWER);
    }
    Ok(())
}

async fn completed(browser: &Browser<'_>) -> anyhow::Result<()> {
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "success")
        .await?;
    let output = format!("{SECTION} > section:first-of-type pre");
    browser.visible_text(&output, ANSWER).await?;
    let id = browser.find(&output).await?;
    let text = browser
        .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
        .await?;
    assert_eq!(text, serde_json::to_string(ANSWER)?);
    let outcomes = format!("{SECTION} > section:last-of-type pre");
    browser.visible_text(&outcomes, ANSWER).await?;
    let id = browser.find(&outcomes).await?;
    let text = browser
        .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
        .await?;
    assert_outcomes(&serde_json::from_str(
        text.as_str().context("missing displayed outcomes")?,
    )?)?;
    absent(
        browser,
        "#native-questions, .native-answer-confirm, .native-answer-retry",
    )
    .await
}

async fn journey(
    browser: &Browser<'_>,
    base: &str,
    pool: &PgPool,
    project: Uuid,
    run: Uuid,
) -> anyhow::Result<()> {
    wait_for_report(pool, project, run, "running").await?;
    inspect_run(browser, base, project, run).await?;
    browser
        .visible_text("#native-questions label", "Which release should ship?")
        .await?;
    browser
        .visible_text("#native-questions", "Node review")
        .await?;
    absent(browser, ".native-answer-confirm").await?;
    browser.fill(".native-answer-value", ANSWER).await?;
    browser.click(".native-answer-review").await?;
    browser
        .visible_text(".native-answer-confirm", "Confirm answer")
        .await?;
    assert_eq!(answers(pool, run).await?, 0);
    browser.click(".native-answer-confirm").await?;
    browser
        .visible_text(".native-answer-status", "Answer queued, not yet committed")
        .await?;
    absent(browser, ".native-answer-confirm, .native-answer-retry").await?;

    let report = wait_for_report(pool, project, run, "success").await?;
    assert_eq!(report["result"], ANSWER);
    assert_eq!(report["execution"], 0);
    assert_eq!(report["questions"], json!([]));
    assert_outcomes(
        report
            .get("outcomes")
            .context("missing recorded outcomes")?,
    )?;
    assert_eq!(answers(pool, run).await?, 1);
    let before = committed(pool, run).await?;
    browser.click("#native-refresh").await?;
    completed(browser).await.context("refresh after answer")?;
    browser.go("about:blank").await?;
    inspect_run(browser, base, project, run).await?;
    completed(browser).await.context("reconnect after answer")?;
    assert_eq!(answers(pool, run).await?, 1);
    assert_eq!(committed(pool, run).await?, before);
    browser.assert_no_browser_exceptions().await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_question_ui_answer_and_reconnect() -> anyhow::Result<()> {
    let dist =
        std::path::PathBuf::from(std::env::var("SCARLETT_DIOXUS_UI_DIST")?).canonicalize()?;
    anyhow::ensure!(
        dist.join("index.html").is_file(),
        "UI dist has no index.html"
    );
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, Some(&dist)).await?;
    let pool = PgPool::connect(&db.url()).await?;
    owner::install(&pool).await?;
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'Question browser fixture', now(), now())")
        .bind(project).execute(&pool).await?;
    let run = owner::start_yaml(
        &pool,
        &project.to_string(),
        "browser-question",
        ASK,
        json!({}),
    )
    .await?;
    let browser = Browser::open(&client).await?;
    let shutdown = CancellationToken::new();
    let mut driver = owner::Owner::new(
        PgPool::connect(&db.url()).await?,
        String::from("question-browser-owner"),
        String::from("question-browser-machine"),
        owner::StandardPolicy::default(),
    );
    let owner = tokio::time::timeout(Duration::from_secs(150), driver.run(shutdown.child_token()));
    let checks = async {
        let result = tokio::time::timeout(
            Duration::from_secs(120),
            journey(&browser, &base, &pool, project, run),
        )
        .await;
        shutdown.cancel();
        result
    };
    let (served, checked) = tokio::join!(owner, checks);
    let closed = browser.command(Method::DELETE, "", Value::Null).await;
    drop(browser);
    drop(driver);
    pool.close().await;
    drop(server);
    checked.context("question UI journey exceeded deadline")??;
    served.context("production owner shutdown exceeded deadline")??;
    closed?;
    Ok(())
}
