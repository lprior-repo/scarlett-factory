#![forbid(unsafe_code)]

use base64::Engine as _;
use reqwest::{blocking::Client, Method};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::io::Write as _;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const CHROMEDRIVER: &str = "/usr/bin/chromedriver";
const CHROMIUM: &str = "/usr/bin/chromium";
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const PALETTE: &str = "dialog[aria-label='Command palette']";
const PICKER_LINKS: &str = "main[data-testid=factory-picker] a";
const SESSIONS_NOTE: &str = "aside.session-sidebar .muted";

struct ChromeDriver {
    child: Child,
    url: String,
}

impl Drop for ChromeDriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_chromedriver() -> Res<ChromeDriver> {
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let child = Command::new(CHROMEDRIVER)
        .arg(format!("--port={port}"))
        .arg("--allowed-ips=127.0.0.1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(ChromeDriver {
        child,
        url: format!("http://127.0.0.1:{port}"),
    })
}

fn driver_call(
    driver: &ChromeDriver,
    client: &Client,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Res<Value> {
    let mut req = client.request(method, format!("{}{}", driver.url, path));
    if let Some(body) = body {
        req = req.json(&body);
    }
    let resp = req.send()?;
    let status = resp.status();
    let text = resp.text()?;
    let parsed: Value = serde_json::from_str(&text)?;
    if !status.is_success() || (parsed.get("value").and_then(|v| v.get("error")).is_some()) {
        return Err(format!("driver call failed: {} {}", status, text).into());
    }
    Ok(parsed.get("value").cloned().unwrap_or(parsed))
}

struct Page<'a> {
    driver: &'a ChromeDriver,
    client: &'a Client,
    session_id: &'a str,
    base: &'a str,
}

impl Page<'_> {
    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Res<Value> {
        driver_call(
            self.driver,
            self.client,
            method,
            &format!("/session/{}{path}", self.session_id),
            body,
        )
    }

    fn path(&self) -> Res<String> {
        let url = self.call(Method::GET, "/url", None)?;
        let url = url.as_str().ok_or("missing page URL")?;
        let path = url.strip_prefix(self.base).unwrap_or(url);
        Ok(path.split(['?', '#']).next().unwrap_or_default().to_owned())
    }

    fn all(&self, css: &str) -> Res<Vec<String>> {
        self.call(
            Method::POST,
            "/elements",
            Some(json!({"using": "css selector", "value": css})),
        )?
        .as_array()
        .ok_or("missing element list")?
        .iter()
        .map(|element| {
            element[ELEMENT_KEY]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "missing element reference".into())
        })
        .collect()
    }

    fn property(&self, element: &str, name: &str) -> Res<String> {
        Ok(self
            .call(
                Method::GET,
                &format!("/element/{element}/property/{name}"),
                None,
            )?
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    fn texts(&self, css: &str) -> Res<Vec<String>> {
        self.all(css)?
            .iter()
            .map(|element| Ok(self.property(element, "textContent")?.trim().to_owned()))
            .collect()
    }

    fn first_text_is(&self, css: &str, expected: &str) -> Res<bool> {
        Ok(self
            .texts(css)?
            .first()
            .is_some_and(|text| text == expected))
    }

    fn link_to(&self, css: &str, route: &str) -> Res<Option<String>> {
        let target = format!("{}{route}", self.base);
        for link in self.all(css)? {
            if self.property(&link, "href")? == target {
                return Ok(Some(link));
            }
        }
        Ok(None)
    }

    fn wait(&self, destination: &str, check: impl Fn() -> Res<bool>) -> Res<()> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match check() {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(error) if error.to_string().contains("stale element reference") => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= until {
                let errors = self.call(Method::POST, "/log", Some(json!({"type": "browser"})))?;
                return Err(format!("{destination} did not render: {errors}").into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn verify_onboarding(page: &Page) -> Res<()> {
    page.wait("Factory onboarding", || {
        if page.path()? != "/onboarding" {
            return Ok(false);
        }
        let Some(onboarding) = page.all("[data-testid=onboarding]")?.into_iter().next() else {
            return Ok(false);
        };
        Ok(page
            .call(Method::GET, &format!("/element/{onboarding}/text"), None)?
            .as_str()
            .is_some_and(|text| text.contains("Create a factory")))
    })
}

fn verify_shortcut(page: &Page) -> Res<()> {
    let key = |kind, value| json!({"type": kind, "value": value});
    let send = |keys: &[Value]| {
        page.call(
            Method::POST,
            "/actions",
            Some(json!({"actions": [{"type": "key", "id": "keyboard", "actions": keys}]})),
        )
    };
    send(&[
        key("keyDown", "\u{e009}"),
        key("keyDown", "k"),
        key("keyUp", "k"),
        key("keyUp", "\u{e009}"),
    ])?;
    page.wait("the focused command palette after Ctrl+K", || {
        Ok(!page.all(&format!("{PALETTE}:focus-within"))?.is_empty())
    })?;
    send(&[key("keyDown", "\u{e00c}"), key("keyUp", "\u{e00c}")])?;
    page.wait("the page without its command palette after Escape", || {
        Ok(page.all(PALETTE)?.is_empty())
    })
}

fn capture_page(
    driver: &ChromeDriver,
    client: &Client,
    session_id: &str,
    path: &std::path::Path,
) -> Res<()> {
    let screenshot = driver_call(
        driver,
        client,
        Method::GET,
        &format!("/session/{session_id}/screenshot"),
        None,
    )?;
    let png = base64::engine::general_purpose::STANDARD
        .decode(screenshot.as_str().ok_or("missing page screenshot")?)?;
    std::fs::write(path, png)?;
    Ok(())
}

fn clear_fixture_board(project: &str) -> Res<()> {
    if !env::var("PGHOST")?.starts_with('/') {
        return Err("board fixture requires an isolated PostgreSQL socket".into());
    }
    let mut psql = Command::new("psql")
        .args([
            "-XqAt",
            "--single-transaction",
            "-v",
            "ON_ERROR_STOP=1",
            "-v",
            &format!("project={project}"),
            "-f",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = psql.stdin.take().ok_or("missing fixture SQL input")?;
    stdin.write_all(
        b"DELETE FROM factory_board_phases \
          WHERE org_id = 'local' AND factory_project_id = :'project' AND board_key = 'work';\n\
          DELETE FROM factory_boards \
          WHERE org_id = 'local' AND factory_project_id = :'project' AND board_key = 'work' \
          RETURNING board_key;\n",
    )?;
    drop(stdin);
    let result = psql.wait_with_output()?;
    if !result.status.success() || result.stdout != b"work\n" {
        return Err("expected exactly one seeded Work board in the disposable fixture".into());
    }
    Ok(())
}

fn record_requests(
    driver: &ChromeDriver,
    client: &Client,
    session_id: &str,
    name: &str,
    output: &mut impl std::io::Write,
) -> Res<()> {
    let logs = driver_call(
        driver,
        client,
        Method::POST,
        &format!("/session/{session_id}/log"),
        Some(json!({"type": "performance"})),
    )?;
    let entries = logs.as_array().ok_or("missing browser performance log")?;
    let mut statuses = HashMap::<String, (Option<u64>, bool)>::new();
    let mut requests = Vec::new();
    for entry in entries {
        let message = entry
            .get("message")
            .and_then(Value::as_str)
            .ok_or("missing browser performance log message")?;
        let perf: Value = serde_json::from_str(message)?;
        let cdp = &perf["message"];
        let params = &cdp["params"];
        let Some(request_id) = params["requestId"].as_str() else {
            continue;
        };
        match cdp["method"].as_str() {
            Some("Network.requestWillBeSent") => requests.push(json!({
                "requestId": request_id,
                "method": params["request"]["method"],
                "url": params["request"]["url"],
            })),
            Some("Network.responseReceived") => {
                statuses.entry(request_id.to_owned()).or_default().0 =
                    params["response"]["status"].as_u64();
            }
            Some("Network.loadingFailed") => {
                statuses.entry(request_id.to_owned()).or_default().1 = true;
            }
            _ => {}
        }
    }
    for mut row in requests {
        let (status, failed) = row["requestId"]
            .as_str()
            .and_then(|id| statuses.get(id).copied())
            .unwrap_or_default();
        row["page"] = json!(name);
        row["status"] = json!(status);
        row["failed"] = json!(failed);
        writeln!(output, "{row}")?;
    }
    Ok(())
}

fn main() -> Res<()> {
    let args: Vec<String> = env::args().collect();
    let port: u16 = args[1].parse()?;
    let output = &args[2];

    assert_eq!(
        env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
        Ok("yes"),
        "requires the isolated parity lab"
    );

    let driver = start_chromedriver()?;
    let client = Client::new();

    let caps = json!({
        "capabilities": {
            "alwaysMatch": {
                "browserName": "chrome",
                "acceptInsecureCerts": true,
                "goog:loggingPrefs": {"performance": "ALL", "browser": "ALL"},
                "goog:chromeOptions": {
                    "binary": CHROMIUM,
                    "args": [
                        "--headless=new",
                        "--no-sandbox",
                        "--disable-gpu",
                        "--window-size=1280,720",
                        "--disable-dev-shm-usage"
                    ]
                }
            }
        }
    });
    let session = driver_call(&driver, &client, Method::POST, "/session", Some(caps))?;
    let session_id = session["sessionId"].as_str().ok_or("missing session id")?;
    println!("ChromeDriver session: {}", session_id);

    let base = format!("http://127.0.0.1:{}", port);
    let page = Page {
        driver: &driver,
        client: &client,
        session_id,
        base: &base,
    };
    let pages = [
        ("home", "/"),
        ("projects", "/projects"),
        ("models", "/settings/models"),
        ("providers", "/settings/providers"),
        ("connections", "/settings/connections"),
        ("rule-decisions", "/rule-decisions"),
    ];

    let mut output_file = std::fs::File::create(output)?;

    for (name, path) in &pages {
        println!("Navigating to {} ({})", name, path);
        let url = format!("{}{}", base, path);
        driver_call(
            &driver,
            &client,
            Method::POST,
            &format!("/session/{}/url", session_id),
            Some(json!({"url": url})),
        )?;
        if *name == "home" {
            verify_onboarding(&page)?;
            verify_shortcut(&page)?;
            let path = std::path::Path::new(output).with_extension("png");
            capture_page(&driver, &client, session_id, &path)?;
            println!("Onboarding rendered: {}", path.display());
        } else if path.starts_with("/settings/") {
            verify_onboarding(&page)?;
            println!("Empty settings entry {path} opened onboarding");
        } else {
            std::thread::sleep(Duration::from_secs(2));
        }

        record_requests(&driver, &client, session_id, name, &mut output_file)?;
    }

    let projects_url = format!("{base}/web/factory/projects");
    for name in ["Settings parity Alpha", "Settings parity Beta"] {
        client
            .post(&projects_url)
            .json(&json!({ "name": name }))
            .send()?
            .error_for_status()?;
    }
    let projects: Value = client
        .get(&projects_url)
        .send()?
        .error_for_status()?
        .json()?;
    let listed = projects["projects"]
        .as_array()
        .ok_or("missing project list")?;
    if listed.len() != 2 {
        return Err("settings redirect fixture did not create two projects".into());
    }
    let first = listed
        .first()
        .and_then(|project| project["id"].as_str())
        .ok_or("missing first factory id")?;
    let second = listed
        .get(1)
        .and_then(|project| project["id"].as_str())
        .ok_or("missing second factory id")?;
    driver_call(
        &driver,
        &client,
        Method::POST,
        &format!("/session/{session_id}/url"),
        Some(json!({ "url": format!("{base}/settings/models") })),
    )?;
    let first_models = format!("/factories/{first}/settings/models");
    let second_models = format!("/factories/{second}/settings/models");
    page.wait(
        "global models factory picker with both project routes",
        || {
            Ok(page.path()? == "/settings/models"
                && page.first_text_is("main[data-testid=factory-picker] h1", "Choose a factory")?
                && page.link_to(PICKER_LINKS, &first_models)?.is_some()
                && page.link_to(PICKER_LINKS, &second_models)?.is_some())
        },
    )?;
    let link = page
        .link_to(PICKER_LINKS, &first_models)?
        .ok_or("the first factory link left the picker")?;
    page.call(
        Method::POST,
        &format!("/element/{link}/click"),
        Some(json!({})),
    )?;
    page.wait("selected first factory Models page", || {
        Ok(page.path()? == first_models
            && page.first_text_is("main h1#settings-models", "Models")?
            && !page.all("#settings-model-scope")?.is_empty()
            && page
                .texts("main h2")?
                .iter()
                .any(|text| text == "Available models"))
    })?;
    driver_call(
        &driver,
        &client,
        Method::POST,
        &format!("/session/{session_id}/url"),
        Some(json!({ "url": format!("{base}/factories/{first}/work") })),
    )?;
    let work = format!("/factories/{first}/work");
    page.wait(
        "first factory Work board with an empty Sessions sidebar",
        || Ok(page.path()? == work && page.first_text_is(SESSIONS_NOTE, "No sessions yet.")?),
    )?;
    println!("Global models settings offered both factories; the first factory Work board has no sessions");
    capture_page(
        &driver,
        &client,
        session_id,
        &std::path::Path::new(output).with_extension("populated.png"),
    )?;
    record_requests(
        &driver,
        &client,
        session_id,
        "populated-factory",
        &mut output_file,
    )?;

    clear_fixture_board(first)?;
    let catalog: Value = client
        .get(format!("{projects_url}/{first}/boards"))
        .send()?
        .error_for_status()?
        .json()?;
    if !catalog["boards"].as_array().is_some_and(Vec::is_empty) {
        return Err("native board fixture did not produce an empty catalog".into());
    }
    let activity: Value = client
        .get(format!("{projects_url}/{first}/session-activity"))
        .send()?
        .error_for_status()?
        .json()?;
    if activity
        != json!({
            "runningSessionIds": [],
            "parkedSessionIds": [],
            "cardStatuses": {},
            "sessionHeldCardIds": [],
            "cards": { "working": 0, "waiting": 0 }
        })
    {
        return Err(format!("unexpected empty factory session activity: {activity}").into());
    }
    driver_call(
        &driver,
        &client,
        Method::POST,
        &format!("/session/{session_id}/url"),
        Some(json!({ "url": format!("{base}/factories/{first}") })),
    )?;
    let index = format!("/factories/{first}");
    page.wait(
        "empty factory index with factory navigation and an empty Sessions sidebar",
        || {
            Ok(page.path()? == index
                && page.first_text_is("main h1", "No boards installed.")?
                && !page.all("aside nav[aria-label=Boards]")?.is_empty()
                && !page
                    .texts("aside a")?
                    .iter()
                    .any(|text| text == "Routing" || text == "Board settings")
                && page.first_text_is(SESSIONS_NOTE, "No sessions yet.")?)
        },
    )?;
    capture_page(
        &driver,
        &client,
        session_id,
        &std::path::Path::new(output).with_extension("index.png"),
    )?;
    record_requests(
        &driver,
        &client,
        session_id,
        "empty-factory",
        &mut output_file,
    )?;
    println!("Empty factory index /factories/{first} rendered with no boards installed");

    driver_call(
        &driver,
        &client,
        Method::DELETE,
        &format!("/session/{}", session_id),
        None,
    )?;
    println!("Captured requests written to {}", output);
    Ok(())
}
