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

fn verify_onboarding(driver: &ChromeDriver, client: &Client, session_id: &str) -> Res<()> {
    wait_for_page(
        driver,
        client,
        session_id,
        "return location.pathname === '/onboarding' && document.querySelector('[data-testid=onboarding]')?.innerText.includes('Create a factory');",
        json!([]),
        "Factory onboarding",
    )
}

fn wait_for_page(
    driver: &ChromeDriver,
    client: &Client,
    session_id: &str,
    script: &str,
    args: Value,
    destination: &str,
) -> Res<()> {
    let endpoint = format!("/session/{session_id}/execute/sync");
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = driver_call(
            driver,
            client,
            Method::POST,
            &endpoint,
            Some(json!({
                "script": script,
                "args": args,
            })),
        )?;
        if ready.as_bool() == Some(true) {
            return Ok(());
        }
        if Instant::now() >= until {
            let errors = driver_call(
                driver,
                client,
                Method::POST,
                &format!("/session/{session_id}/log"),
                Some(json!({"type": "browser"})),
            )?;
            return Err(format!("{destination} did not render: {errors}").into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn verify_shortcut(driver: &ChromeDriver, client: &Client, session_id: &str) -> Res<()> {
    let actions = format!("/session/{session_id}/actions");
    let script = format!("/session/{session_id}/execute/sync");
    let key = |kind, value| json!({"type": kind, "value": value});
    let send = |keys: &[Value]| {
        driver_call(
            driver,
            client,
            Method::POST,
            &actions,
            Some(json!({"actions": [{"type": "key", "id": "keyboard", "actions": keys}]})),
        )
    };
    let palette_state = || {
        driver_call(
            driver,
            client,
            Method::POST,
            &script,
            Some(json!({
                "script": "const dialog = document.querySelector('[role=dialog][aria-label=\"Command palette\"]'); return dialog ? (dialog.contains(document.activeElement) ? 'focused' : 'open') : 'closed';",
                "args": [],
            })),
        )
    };
    send(&[
        key("keyDown", "\u{e009}"),
        key("keyDown", "k"),
        key("keyUp", "k"),
        key("keyUp", "\u{e009}"),
    ])?;
    if palette_state()?.as_str() != Some("focused") {
        return Err("Ctrl+K did not open and focus the command palette".into());
    }
    send(&[key("keyDown", "\u{e00c}"), key("keyUp", "\u{e00c}")])?;
    if palette_state()?.as_str() != Some("closed") {
        return Err("Escape did not close the command palette".into());
    }
    Ok(())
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
            verify_onboarding(&driver, &client, session_id)?;
            verify_shortcut(&driver, &client, session_id)?;
            let path = std::path::Path::new(output).with_extension("png");
            capture_page(&driver, &client, session_id, &path)?;
            println!("Onboarding rendered: {}", path.display());
        } else if path.starts_with("/settings/") {
            verify_onboarding(&driver, &client, session_id)?;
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
    wait_for_page(
        &driver,
        &client,
        session_id,
        "const picker = document.querySelector('main[data-testid=factory-picker]'); const paths = [...(picker ? picker.querySelectorAll('a') : [])].map(a => new URL(a.href).pathname); const route = id => '/factories/' + id + '/settings/models'; return location.pathname === '/settings/models' && picker?.querySelector('h1')?.textContent?.trim() === 'Choose a factory' && paths.includes(route(arguments[0])) && paths.includes(route(arguments[1]));",
        json!([first, second]),
        "global models factory picker with both project routes",
    )?;
    driver_call(
        &driver,
        &client,
        Method::POST,
        &format!("/session/{session_id}/execute/sync"),
        Some(json!({
            "script": "const route = '/factories/' + arguments[0] + '/settings/models'; const link = [...document.querySelectorAll('[data-testid=factory-picker] a')].find(a => new URL(a.href).pathname === route); if (!link) return false; link.click(); return true;",
            "args": [first],
        })),
    )?;
    wait_for_page(
        &driver,
        &client,
        session_id,
        "return location.pathname === arguments[0] && document.querySelector('main h1#settings-models')?.textContent?.trim() === 'Models' && !!document.querySelector('#settings-model-scope') && [...document.querySelectorAll('main h2')].some(node => node.textContent?.trim() === 'Available models');",
        json!([format!("/factories/{first}/settings/models")]),
        "selected first factory Models page",
    )?;
    driver_call(
        &driver,
        &client,
        Method::POST,
        &format!("/session/{session_id}/url"),
        Some(json!({ "url": format!("{base}/factories/{first}/work") })),
    )?;
    wait_for_page(
        &driver,
        &client,
        session_id,
        "return location.pathname === arguments[0] && document.querySelector('aside.session-sidebar .muted')?.textContent?.trim() === 'No sessions yet.';",
        json!([format!("/factories/{first}/work")]),
        "first factory Work board with an empty Sessions sidebar",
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
    wait_for_page(
        &driver,
        &client,
        session_id,
        "return location.pathname === arguments[0] && document.querySelector('main h1')?.textContent?.trim() === 'No boards installed.' && !!document.querySelector('aside nav[aria-label=Boards]') && ![...document.querySelectorAll('aside a')].some(a => ['Routing', 'Board settings'].includes(a.textContent.trim())) && document.querySelector('aside.session-sidebar .muted')?.textContent?.trim() === 'No sessions yet.';",
        json!([format!("/factories/{first}")]),
        "empty factory index with factory navigation and an empty Sessions sidebar",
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
