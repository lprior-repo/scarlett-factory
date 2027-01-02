use super::*;
use anyhow::Context as _;
use reqwest::Method;

#[path = "browser/structured.rs"]
mod structured;

const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";
const SECTION: &str = "section[aria-labelledby='native-run-heading']";

struct Browser<'a> {
    client: &'a reqwest::Client,
    session: String,
    _driver: Server,
    _profile: tempfile::TempDir,
}

async fn call(
    client: &reqwest::Client,
    method: Method,
    url: &str,
    body: Value,
) -> anyhow::Result<Value> {
    let request = client.request(method, url);
    let request = if body.is_null() {
        request
    } else {
        request.json(&body)
    };
    let response = request.send().await?;
    let status = response.status();
    let mut reply: Value = response.json().await?;
    if !status.is_success() {
        let message = reply["value"]["message"].as_str().map_or("", |value| value);
        let reason = if message.contains("Chrome instance exited") {
            "Chrome instance exited during session creation"
        } else if message.contains("cannot find Chrome binary") {
            "Chrome binary unavailable"
        } else if message.contains("only supports Chrome version") {
            "Chrome and ChromeDriver versions differ"
        } else {
            match reply["value"]["error"].as_str() {
                Some("element click intercepted") => "element click intercepted",
                Some("element not interactable") => "element not interactable",
                Some("invalid argument") => "invalid argument",
                Some("invalid element state") => "invalid element state",
                Some("invalid selector") => "invalid selector",
                Some("stale element reference") => "stale element reference",
                Some("no such element") => "no such element",
                Some("no such window") => "no such window",
                Some("no such frame") => "no such frame",
                Some("javascript error") => "javascript error",
                Some("script timeout") => "script timeout",
                Some("timeout") => "timeout",
                Some("unknown command") => "unknown command",
                Some("unsupported operation") => "unsupported operation",
                Some("session not created") => "session not created",
                Some("invalid session id") => "invalid session id",
                Some("move target out of bounds") => "move target out of bounds",
                Some("unknown error") => "unknown error",
                _ => "unclassified WebDriver failure",
            }
        };
        anyhow::bail!("WebDriver command failed: {status}: {reason}");
    }
    anyhow::ensure!(
        reply["value"]["error"].is_null(),
        "WebDriver returned an error"
    );
    Ok(reply["value"].take())
}

impl<'a> Browser<'a> {
    async fn open(client: &'a reqwest::Client) -> anyhow::Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let profile = tempfile::tempdir()?;
        let mut driver = Server(
            Command::new("chromedriver")
                .arg(format!("--port={port}"))
                .arg("--allowed-ips=127.0.0.1")
                .env("HOME", profile.path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let base = format!("http://127.0.0.1:{port}");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if client
                .get(format!("{base}/status"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            anyhow::ensure!(driver.0.try_wait()?.is_none(), "chromedriver exited");
            anyhow::ensure!(Instant::now() < deadline, "chromedriver readiness timeout");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let reply = call(client, Method::POST, &format!("{base}/session"), json!({"capabilities": {"alwaysMatch": {
            "browserName": "chrome",
            "goog:loggingPrefs": {"browser": "ALL"},
            "goog:chromeOptions": {"args": [
                "--headless", "--window-size=1200,900", "--disable-background-networking",
                "--disable-component-update", "--disable-sync", "--no-first-run",
                "--proxy-server=http://127.0.0.1:9", "--proxy-bypass-list=127.0.0.1;localhost;[::1]",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]",
                format!("--user-data-dir={}", profile.path().display())
            ]}
        }}})).await?;
        let id = reply["sessionId"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing session id"))?;
        Ok(Self {
            client,
            session: format!("{base}/session/{id}"),
            _driver: driver,
            _profile: profile,
        })
    }

    async fn command(&self, method: Method, path: &str, body: Value) -> anyhow::Result<Value> {
        let operation = match path.rsplit('/').next() {
            Some("click") => "WebDriver click",
            Some("clear") => "WebDriver clear",
            Some("value") => "WebDriver value",
            Some("elements") => "WebDriver elements",
            Some("text") => "WebDriver text",
            Some("displayed") => "WebDriver displayed",
            Some("url") => "WebDriver navigation",
            Some("window") => "WebDriver window",
            Some("handles") => "WebDriver handles",
            Some("log") => "WebDriver console observation",
            Some("href") => "WebDriver link property",
            _ => "WebDriver other command",
        };
        call(
            self.client,
            method,
            &format!("{}{path}", self.session),
            body,
        )
        .await
        .context(operation)
    }

    async fn assert_no_browser_exceptions(&self) -> anyhow::Result<()> {
        let logs = tokio::time::timeout(
            Duration::from_secs(20),
            self.command(Method::POST, "/se/log", json!({"type": "browser"})),
        )
        .await
        .map_err(|_| anyhow::anyhow!("browser console observation timed out"))??;
        let entries = logs
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("browser console response class: invalid-array"))?;
        anyhow::ensure!(
            entries.len() <= 10_000,
            "browser console entry limit exceeded"
        );
        let mut panics = 0_usize;
        let mut exceptions = 0_usize;
        let mut traps = 0_usize;
        for entry in entries {
            let message = entry["message"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("browser console entry class: missing-message"))?;
            anyhow::ensure!(
                message.len() <= 1_048_576,
                "browser console message limit exceeded"
            );
            let message = message.to_ascii_lowercase();
            if message.contains("panicked at")
                || message.contains("panic occurred")
                || message.contains("console_error_panic_hook")
                || message.contains("rust panic")
            {
                panics += 1;
            }
            if message.contains("uncaught") || message.contains("unhandled promise rejection") {
                exceptions += 1;
            }
            if message.contains("runtimeerror:")
                || message.contains("wasm trap")
                || message.contains("memory access out of bounds")
            {
                traps += 1;
            }
        }
        anyhow::ensure!(
            panics + exceptions + traps == 0,
            "browser console failure counts: panic={panics}, uncaught={exceptions}, wasm-trap={traps}"
        );
        Ok(())
    }

    async fn go(&self, url: &str) -> anyhow::Result<()> {
        self.command(Method::POST, "/url", json!({"url": url}))
            .await?;
        Ok(())
    }

    async fn find(&self, css: &str) -> anyhow::Result<String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let found = self
                .command(
                    Method::POST,
                    "/elements",
                    json!({"using": "css selector", "value": css}),
                )
                .await?;
            let items = found
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("invalid element list"))?;
            if items.len() == 1 {
                return Ok(items[0][ELEMENT]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("missing element id"))?
                    .to_owned());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "element timeout: {css}, matches: {}",
                items.len()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn fill(&self, css: &str, value: &str) -> anyhow::Result<()> {
        let id = self.find(css).await?;
        self.command(Method::POST, &format!("/element/{id}/clear"), json!({}))
            .await?;
        self.command(
            Method::POST,
            &format!("/element/{id}/value"),
            json!({"text": value}),
        )
        .await?;
        Ok(())
    }

    async fn click(&self, css: &str) -> anyhow::Result<()> {
        let id = self.find(css).await?;
        self.command(Method::POST, &format!("/element/{id}/click"), json!({}))
            .await
            .with_context(|| format!("click selector: {css}"))?;
        Ok(())
    }

    async fn visible_text(&self, css: &str, expected: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let id = self.find(css).await?;
            let text = self
                .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
                .await?;
            let visible = self
                .command(
                    Method::GET,
                    &format!("/element/{id}/displayed"),
                    Value::Null,
                )
                .await?;
            if text.as_str().is_some_and(|text| text.contains(expected)) && visible == true {
                return Ok(());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "visible text mismatch for {css}: {text}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn inspect_form(browser: &Browser<'_>, base: &str, runs: &Runs) -> anyhow::Result<()> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &runs.project.to_string())
        .await?;
    browser
        .fill("#native-run-id", &runs.run.to_string())
        .await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &runs.run.to_string())
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
        .await?;
    let link = browser
        .find(&format!("{SECTION} a[href$='/diagram']"))
        .await?;
    let href = browser
        .command(
            Method::GET,
            &format!("/element/{link}/property/href"),
            Value::Null,
        )
        .await?;
    let expected = format!("{base}/api/flow/{}/runs/{}/diagram", runs.project, runs.run);
    anyhow::ensure!(href == expected, "diagram link does not match selected run");
    missing_selection(browser, runs).await?;
    browser
        .click(&format!("{SECTION} a[href$='/diagram']"))
        .await?;
    diagram_tab(browser, &expected, "wait").await
}

async fn execution_selection(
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
        .visible_text("label[for='native-execution']", "Execution attempt")
        .await?;
    for (value, execution, present, absent_output) in [
        (None, "1", "current-output", "prior-output"),
        (Some("0"), "0", "prior-output", "current-output"),
        (Some(""), "1", "current-output", "prior-output"),
    ] {
        if let Some(value) = value {
            browser
                .click(&format!("#native-execution option[value='{value}']"))
                .await?;
        }
        absent(browser, "#native-cancel").await?;
        browser
            .visible_text(&format!("{SECTION} dl dd:nth-of-type(4)"), execution)
            .await?;
        browser
            .visible_text(&format!("{SECTION} dl dd:nth-of-type(5)"), "1")
            .await?;
        let outcomes = format!("{SECTION} > section:last-of-type pre");
        browser.visible_text(&outcomes, present).await?;
        let id = browser.find(&outcomes).await?;
        let text = browser
            .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
            .await?;
        anyhow::ensure!(
            text.as_str()
                .is_some_and(|text| !text.contains(absent_output)),
            "outcomes leaked another execution"
        );
        let query = if execution == "0" { "?execution=0" } else { "" };
        let expected = format!("{base}/api/flow/{project}/runs/{run}/diagram{query}");
        let link = browser
            .find(&format!("{SECTION} a[target='_blank']"))
            .await?;
        let href = browser
            .command(
                Method::GET,
                &format!("/element/{link}/property/href"),
                Value::Null,
            )
            .await?;
        anyhow::ensure!(
            href == expected,
            "diagram link does not match selected execution"
        );
        let select = browser.find("#native-execution").await?;
        let selected = browser
            .command(
                Method::GET,
                &format!("/element/{select}/property/value"),
                Value::Null,
            )
            .await?;
        anyhow::ensure!(
            selected == value.map_or("", |value| value),
            "execution selector does not match loaded report: {selected}"
        );
        if execution == "0" {
            let original = browser.command(Method::GET, "/window", Value::Null).await?;
            browser
                .click(&format!("{SECTION} a[target='_blank']"))
                .await?;
            diagram_tab(browser, &expected, "first").await?;
            browser.click("article details summary").await?;
            browser
                .visible_text("pre[aria-label='Node output']", "prior-output")
                .await?;
            browser
                .command(Method::DELETE, "/window", Value::Null)
                .await?;
            browser
                .command(Method::POST, "/window", json!({"handle": original}))
                .await?;
        }
    }
    Ok(())
}

async fn absent(browser: &Browser<'_>, css: &str) -> anyhow::Result<()> {
    let elements = browser
        .command(
            Method::POST,
            "/elements",
            json!({"using": "css selector", "value": css}),
        )
        .await?;
    anyhow::ensure!(
        elements.as_array().is_some_and(Vec::is_empty),
        "unexpected element: {css}"
    );
    Ok(())
}

async fn missing_selection(browser: &Browser<'_>, runs: &Runs) -> anyhow::Result<()> {
    let missing = Uuid::new_v4().to_string();
    browser.fill("#native-run-id", &missing).await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(
            &format!("{SECTION} [role=alert]"),
            "Could not load this native run",
        )
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &missing)
        .await?;
    absent(browser, &format!("{SECTION} dl")).await?;
    absent(browser, &format!("{SECTION} a[href$='/diagram']")).await?;
    browser
        .fill("#native-run-id", &runs.run.to_string())
        .await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
        .await?;
    absent(browser, &format!("{SECTION} [role=alert]")).await?;
    Ok(())
}

async fn diagram_tab(browser: &Browser<'_>, expected: &str, node: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let handles = loop {
        let value = browser
            .command(Method::GET, "/window/handles", Value::Null)
            .await?;
        let handles = value
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing window handles"))?;
        if handles.len() == 2 {
            break handles.to_vec();
        }
        anyhow::ensure!(Instant::now() < deadline, "diagram tab did not open");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    for handle in handles {
        browser
            .command(Method::POST, "/window", json!({"handle": handle}))
            .await?;
        if browser.command(Method::GET, "/url", Value::Null).await? == expected {
            browser.visible_text("svg", node).await?;
            return Ok(());
        }
    }
    anyhow::bail!("diagram URL not found in browser windows")
}

async fn discover_and_cancel(
    browser: &Browser<'_>,
    base: &str,
    pool: &PgPool,
    runs: &Runs,
) -> anyhow::Result<()> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .click(&format!(
            "#native-project-picker option[value='{}']",
            runs.project
        ))
        .await?;
    browser
        .visible_text("#native-run-table", &runs.run.to_string())
        .await?;
    browser
        .click("#native-run-status option[value='running']")
        .await?;
    browser
        .click(&format!("button[data-native-run='{}']", runs.run))
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &runs.run.to_string())
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
        .await?;
    let before = super::discovery::effects(pool, runs.run).await?;
    browser.click("#native-cancel").await?;
    browser
        .find("[role='group'][aria-label='Confirm root cancellation']")
        .await?;
    browser.click("#native-cancel-dismiss").await?;
    absent(browser, "#native-cancel-confirm").await?;
    assert_eq!(super::discovery::effects(pool, runs.run).await?, before);
    browser.click("#native-cancel").await?;
    browser.click("#native-cancel-confirm").await?;
    browser
        .visible_text("#native-cancel-status", "queued")
        .await?;
    let queued = super::discovery::effects(pool, runs.run).await?;
    assert_eq!(
        queued["inbox"].as_i64(),
        before["inbox"].as_i64().map(|count| count + 1)
    );
    super::discovery::finish_cancel(pool, runs.run).await?;
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .click(&format!(
            "#native-project-picker option[value='{}']",
            runs.project
        ))
        .await?;
    browser
        .click("#native-run-status option[value='cancelled']")
        .await?;
    browser
        .click(&format!("button[data-native-run='{}']", runs.run))
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "cancelled")
        .await?;
    absent(browser, "#native-cancel").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_flow_browser_form_and_diagram() -> anyhow::Result<()> {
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
    let runs = seed(&pool).await?;
    let restarted = restarted_run(&pool, runs.project).await?;
    let browser = Browser::open(&client).await?;
    let result = async {
        execution_selection(&browser, &base, runs.project, restarted)
            .await
            .context("journey: execution selection")?;
        discover_and_cancel(&browser, &base, &pool, &runs)
            .await
            .context("journey: discovery and cancellation")?;
        let fresh = seed(&pool).await?;
        inspect_form(&browser, &base, &fresh)
            .await
            .context("journey: manual inspection and diagram")?;
        browser
            .assert_no_browser_exceptions()
            .await
            .context("journey: console observation")
    }
    .await;
    let closed = browser.command(Method::DELETE, "", Value::Null).await;
    drop(browser);
    pool.close().await;
    drop(server);
    result?;
    closed?;
    Ok(())
}
