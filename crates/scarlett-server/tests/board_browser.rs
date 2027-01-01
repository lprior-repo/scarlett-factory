#![forbid(unsafe_code)]

use rig_reqwest::reqwest::{Client, Method};
use serde_json::{Value, json};
use std::error::Error;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::time::{Instant, sleep};

type Res<T> = Result<T, Box<dyn Error>>;

const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const POLL: Duration = Duration::from_millis(100);
const WAIT: Duration = Duration::from_secs(30);
const HEAD: &str = "cafe123";
const PULL_URL: &str = "https://github.com/o/r/pull/7";

fn free_port() -> Res<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

async fn call(http: &Client, method: Method, url: &str, body: Option<Value>) -> Res<(u16, Value)> {
    let request = http.request(method, url).timeout(WAIT);
    let request = match body {
        Some(body) => request
            .header("content-type", "application/json")
            .body(body.to_string()),
        None => request,
    };
    let response = request.send().await?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await?;
    Ok((
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())),
    ))
}

async fn wait_ready(http: &Client, url: &str, child: &mut Child, name: &str) -> Res<()> {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok((200, _)) = call(http, Method::GET, url, None).await {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            return Err(format!("{name} stopped with {status}").into());
        }
        if Instant::now() >= deadline {
            return Err(format!("{name} was not ready within {WAIT:?}").into());
        }
        sleep(POLL).await;
    }
}

fn start_server(home: &Path, dist: &Path, database_url: &str, port: u16) -> Res<Child> {
    let log = std::fs::File::create(home.join("server.log"))?;
    Ok(Command::new(env!("CARGO_BIN_EXE_dev"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").ok_or("PATH is not set")?)
        .env("HOME", home)
        .env("DATABASE_URL", database_url)
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("SCARLETT_SKIP_DOTENV", "true")
        .env("SCARLETT_OFFLINE", "true")
        .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
        .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
        .env("SCARLETT_TURN_PROVIDER_URL", "http://127.0.0.1:9/v1")
        .env("SCARLETT_TURN_MODEL", "unused")
        .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
        .env("SCARLETT_DIOXUS_UI_DIST", dist)
        .env("SCARLETT_APP_DATA_DIR", home.join("app"))
        .env("PORT", port.to_string())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?)
}

struct Browser<'a> {
    http: &'a Client,
    session: String,
}

impl<'a> Browser<'a> {
    async fn open(http: &'a Client, driver: &str) -> Res<Self> {
        let (status, body) = call(
            http,
            Method::POST,
            &format!("{driver}/session"),
            Some(json!({"capabilities": {"alwaysMatch": {
                "browserName": "chrome",
                "goog:chromeOptions": {"args": [
                    "--headless", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                    "--window-size=1200,900"
                ]}
            }}})),
        )
        .await?;
        let id = body["value"]["sessionId"]
            .as_str()
            .ok_or_else(|| format!("browser session refused with {status}: {body}"))?;
        Ok(Self {
            http,
            session: format!("{driver}/session/{id}"),
        })
    }

    async fn command(&self, method: Method, path: &str, body: Option<Value>) -> Res<Value> {
        let (status, mut reply) =
            call(self.http, method, &format!("{}{path}", self.session), body).await?;
        if status != 200 {
            return Err(format!("{path} failed with {status}: {reply}").into());
        }
        Ok(reply["value"].take())
    }

    async fn go(&self, url: &str) -> Res<()> {
        self.command(Method::POST, "/url", Some(json!({"url": url})))
            .await?;
        Ok(())
    }

    async fn find_all(&self, css: &str) -> Res<Vec<String>> {
        let found = self
            .command(
                Method::POST,
                "/elements",
                Some(json!({"using": "css selector", "value": css})),
            )
            .await?;
        found
            .as_array()
            .ok_or("element search did not return a list")?
            .iter()
            .map(|element| {
                Ok(element[ELEMENT_KEY]
                    .as_str()
                    .ok_or("element has no identifier")?
                    .to_owned())
            })
            .collect()
    }

    async fn find(&self, css: &str) -> Res<String> {
        let deadline = Instant::now() + WAIT;
        loop {
            let mut found = self.find_all(css).await?;
            match found.len() {
                1 => return Ok(found.remove(0)),
                count if Instant::now() >= deadline => {
                    let body = self.find_all("body").await?;
                    let page = match body.first() {
                        Some(body) => self.text(body).await?,
                        None => String::new(),
                    };
                    return Err(
                        format!("{css} matched {count} elements, not 1, in:\n{page}").into(),
                    );
                }
                _ => sleep(POLL).await,
            }
        }
    }

    async fn text(&self, element: &str) -> Res<String> {
        let text = self
            .command(Method::GET, &format!("/element/{element}/text"), None)
            .await?;
        Ok(text.as_str().ok_or("element has no text")?.to_owned())
    }

    async fn expect_text(&self, css: &str, expected: &str) -> Res<()> {
        let element = self.find(css).await?;
        assert_eq!(self.text(&element).await?, expected, "{css}");
        Ok(())
    }

    async fn expect_attribute(&self, css: &str, name: &str, expected: &str) -> Res<()> {
        let element = self.find(css).await?;
        let value = self
            .command(
                Method::GET,
                &format!("/element/{element}/attribute/{name}"),
                None,
            )
            .await?;
        assert_eq!(value, expected, "{css} {name}");
        Ok(())
    }

    async fn click(&self, css: &str) -> Res<()> {
        let element = self.find(css).await?;
        self.command(
            Method::POST,
            &format!("/element/{element}/click"),
            Some(json!({})),
        )
        .await?;
        Ok(())
    }

    async fn close(self) -> Res<()> {
        self.command(Method::DELETE, "", None).await?;
        Ok(())
    }
}

async fn reviewed_card(http: &Client, origin: &str, pool: &sqlx::PgPool) -> Res<(String, String)> {
    let (status, body) = call(
        http,
        Method::POST,
        &format!("{origin}/web/factory/projects"),
        Some(json!({"name": "Board browser test"})),
    )
    .await?;
    assert_eq!(status, 201, "create project: {body}");
    let project = body["project"]["id"].as_str().ok_or("no project id")?;
    let (status, body) = call(
        http,
        Method::POST,
        &format!("{origin}/web/factory/projects/{project}/work-items"),
        Some(json!({"title": "Ship the review badge", "board": "work"})),
    )
    .await?;
    assert_eq!(status, 200, "create card: {body}");
    let card = body["workItem"]["id"].as_str().ok_or("no card id")?;
    let (status, body) = call(
        http,
        Method::POST,
        &format!("{origin}/web/factory/projects/{project}/work-items/{card}/transition"),
        Some(json!({
            "board": "work", "stage": "pr-review", "expectedRevision": 1,
            "requestId": uuid::Uuid::new_v4().to_string(), "cause": "board browser test"
        })),
    )
    .await?;
    assert_eq!(status, 200, "move card to review: {body}");

    let changed = sqlx::query(
        "WITH card AS (
           UPDATE factory_board_items SET metadata = coalesce(metadata, '{}'::jsonb) || $3
           WHERE id::text = $1 AND factory_project_id::text = $2
           RETURNING org_id, factory_project_id, work_item_id)
         INSERT INTO factory_work_item_sources
           (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
            external_id, labels, metadata, state, role, url, created_at, updated_at)
         SELECT gen_random_uuid(), org_id, factory_project_id, work_item_id, 'github', 'github',
            'pull-request', 'pr-7', '[]', '{\"githubPullRequestNumber\":7,\"state\":\"open\"}',
            'open', 'attached', $4, now(), now() FROM card",
    )
    .bind(card)
    .bind(project)
    .bind(json!({
        "openPullRequestNumber": 7, "pullRequestHeadSha": HEAD,
        "reviewedPullRequestNumber": 7, "reviewedHeadSha": HEAD,
        "reviewVerdict": "approve", "reviewFindings": "Nothing to fix"
    }))
    .bind(PULL_URL)
    .execute(pool)
    .await?;
    assert_eq!(
        changed.rows_affected(),
        1,
        "record the reviewed pull request"
    );
    Ok((project.to_owned(), card.to_owned()))
}

async fn check_board_and_card(
    browser: &Browser<'_>,
    origin: &str,
    project: &str,
    card: &str,
) -> Res<()> {
    let work = format!("/dioxus/factories/{project}/work");
    browser.go(&format!("{origin}{work}")).await?;
    let link = "details[data-phase='pr-review'] ul.cards li a";
    browser
        .expect_attribute(link, "href", &format!("{work}?item={card}"))
        .await?;
    let badge = "details[data-phase='pr-review'] .review-badge";
    browser.expect_text(badge, "#7 · Approved").await?;
    browser
        .expect_attribute(badge, "data-verdict", "approved")
        .await?;

    browser.click(link).await?;
    browser
        .expect_text(
            "article[data-testid='card-detail'] h2",
            "Ship the review badge",
        )
        .await?;
    let review = "section[data-testid='card-review']";
    let pull = format!("{review} a");
    browser.expect_text(&pull, "#7").await?;
    browser.expect_attribute(&pull, "href", PULL_URL).await?;
    browser
        .expect_text(&format!("{review} .review-badge"), "Approved")
        .await?;
    browser
        .expect_text(&format!("{review} p.description"), "Nothing to fix")
        .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, Chromium and a built web app: scripts/release-gate.sh board-browser"]
async fn board_and_card_page_show_the_pull_request_review() -> Res<()> {
    let dist = std::env::var("SCARLETT_BOARD_BROWSER_DIST")?;
    let database_url = std::env::var("SCARLETT_PG_TEST_URL")?;
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB")?,
        "yes",
        "this test writes to its database"
    );
    let home = tempfile::tempdir()?;
    let http = Client::builder().no_proxy().build()?;

    let port = free_port()?;
    let origin = format!("http://127.0.0.1:{port}");
    let mut server = start_server(home.path(), Path::new(&dist), &database_url, port)?;
    if let Err(error) = wait_ready(&http, &format!("{origin}/ready"), &mut server, "server").await {
        let log = std::fs::read_to_string(home.path().join("server.log"))?;
        return Err(format!("{error}\n{log}").into());
    }
    let pool = sqlx::PgPool::connect(&database_url).await?;
    let mut headers = rig_reqwest::reqwest::header::HeaderMap::new();
    headers.insert("origin", origin.parse()?);
    let setup = Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()?;
    let (project, card) = reviewed_card(&setup, &origin, &pool).await?;

    let port = free_port()?;
    let driver = format!("http://127.0.0.1:{port}");
    let mut chromedriver = Command::new("chromedriver")
        .arg(format!("--port={port}"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    wait_ready(
        &http,
        &format!("{driver}/status"),
        &mut chromedriver,
        "chromedriver",
    )
    .await?;
    let browser = Browser::open(&http, &driver).await?;
    let result = check_board_and_card(&browser, &origin, &project, &card).await;
    browser.close().await?;
    result
}
