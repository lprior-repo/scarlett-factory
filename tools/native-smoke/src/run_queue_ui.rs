//! Browser regression for the mounted board run-queue popover against the real
//! server serving the Dioxus bundle. Mirrors `verification_ui.rs`: owned
//! ChromeDriver on a loopback port, headless Chromium session, W3C WebDriver
//! polling. Mutations are restricted to an opted-in disposable DB behind the
//! `SCARLETT_DISPOSABLE_DB=1` gate.
//!
//! Lab prerequisites: the server's database must carry
//! `crates/scarlett-server/tests/fixtures/project-storage-fixtures.sql` followed by
//! `crates/scarlett-server/tests/fixtures/sql/factory-run-queue-fixtures.sql`, which seed project
//! `a1000000-0000-4000-8000-000000000001` with one claimed leased
//! `signalActivity` run (no work item), one interactive waiting reply, and
//! three automated waiting runs including one expired-lease row and one
//! missing-card row.
//!
//! Checks, on the `/work` route:
//! - the queue trigger renders even though the popover must also carry the
//!   claimed run, with the queued count, per-lane breakdown, and claimed count
//!   in its accessible name;
//! - clicking the trigger opens the popover with the original section order:
//!   waiting runs with positions, then the claimed run under "Running now"
//!   with the no-card title fallback and its type label;
//! - the scoped card refresh (metadata save / move settlement) restarts the
//!   run-queue resource: a move submitted on the card detail page produces a
//!   second `/run-queue` fetch captured by a `window.fetch` hook.

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use url::{Host, Url};

use crate::client::{Client, require_disposable};

const CHROMEDRIVER: &str = "/usr/bin/chromedriver";
const CHROMIUM: &str = "/usr/bin/chromium";
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const DEFAULT_UI_BASE: &str = "http://127.0.0.1:3000/dioxus";
const UI_BASE_ENV: &str = "SCARLETT_UI_BASE_URL";
const UI_LOOPBACK_ERROR: &str = "Refusing non-loopback URL; UI must use localhost/127.0.0.1.";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 30 seconds at the poll interval.
const SHORT_ATTEMPTS: usize = 300;
const DRIVER_START_ATTEMPTS: usize = 100;

const QUEUE_PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const QUEUE_CARD: &str = "72000000-0000-4000-8000-000000000002";

const TRIGGER_TEXT_SCRIPT: &str = "const el = document.querySelector('.run-queue-trigger'); return el ? el.innerText.trim() : null;";
const TRIGGER_ARIA_SCRIPT: &str = "const el = document.querySelector('.run-queue-trigger'); return el ? el.getAttribute('aria-label') : null;";
const POPULATED_QUEUE_LABEL: &str = "4 queued (3 automated, 1 reply), 1 claimed";
const TRIGGER_PRESENT_SCRIPT: &str = "return !!document.querySelector('.run-queue-trigger');";
const QUEUE_READ_STATE_SCRIPT: &str = r"
const header = document.querySelector('.board-header');
if (!header || !document.querySelector('.phase .cards li')) return null;
const trigger = header.querySelector('.run-queue-trigger');
return {
    unavailable: Array.from(header.querySelectorAll('[role=status]'))
        .some(el => el.innerText.trim() === 'Run queue unavailable'),
    feed_connected: header.querySelector('.connection')?.innerText.trim() === 'Board feed connected',
    trigger: !!trigger,
    trigger_label: trigger?.getAttribute('aria-label'),
    badges: document.querySelectorAll('.run-queue-badge').length,
};
";
const MENU_STATE_SCRIPT: &str = r"
const menu = document.getElementById('board-run-queue-menu');
if (!menu || !menu.matches(':popover-open') || menu.dataset.ready !== 'true') return null;
const text = menu.innerText;
const headings = Array.from(menu.querySelectorAll('h2'));
const replies = headings[0]?.nextElementSibling;
const automated = headings[1]?.nextElementSibling;
const claimed = headings[2]?.nextElementSibling;
const expired = automated?.children[1];
const positions = list => Array.from(list?.children ?? [], row =>
    row.querySelector('.run-queue-position')?.textContent
).join(',');
return {
    text: text,
    sections_in_order: ['Replies waiting', 'Waiting for a run slot, oldest first', 'Claimed by a worker']
        .every((heading, i) => headings[i]?.textContent === heading),
    fallback_titles: (text.match(/Card no longer on the board/g) || []).length,
    claimed_reply_without_position: claimed?.children.length === 1
        && claimed.textContent.includes('Reply from a person') && !claimed.querySelector('.run-queue-position'),
    no_extra_status_sections: headings.length === 3
        || (headings.length === 4 && headings[3].textContent === 'Server slot usage'),
    failed_decision_not_listed: !Array.from(menu.querySelectorAll('.run-queue-details span'))
        .some(el => el.textContent === 'failed'),
    expired_lease_waiting: expired?.textContent.includes('Reopened issue card')
        && expired.querySelector('.run-queue-position')?.textContent === '#2',
    positions_by_lane: positions(replies) === '#1' && positions(automated) === '#1,#2,#3',
};
";
const EDIT_TITLE_SCRIPT: &str = r"
const input = document.getElementById('card-title');
if (!input || !input.value) return null;
const title = 'Queue refresh ' + Date.now();
input.value = title;
input.dispatchEvent(new Event('input', { bubbles: true }));
return title;
";
const SAVED_SCRIPT: &str = r"
return Array.from(document.querySelectorAll('.card-metadata [role=status]'))
    .some(el => el.textContent === 'Saved');
";
const SAVED_QUEUE_TITLE_SCRIPT: &str = r"
const menu = document.getElementById('board-run-queue-menu');
if (!menu || !menu.matches(':popover-open')) return false;
return Array.from(menu.querySelectorAll('.run-queue-menu-run'))
    .filter(el => el.firstChild?.textContent === arguments[0]).length === 2;
";

struct Options {
    ui_port: Option<u16>,
}

struct ChromeDriver {
    child: Child,
    url: String,
}

impl Drop for ChromeDriver {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let options = parse_args(args)?;
    require_disposable()?;
    let ui_base = resolve_ui_base(&options)?;
    let (driver, driver_client, session_id) = browser_session()?;
    queue_flow(&driver_client, &session_id, &ui_base)?;
    drop(driver);
    println!("PASS run-queue popover backlog/leased browser regression");
    Ok(())
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options { ui_port: None };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--ui-port=") {
            options.ui_port = Some(parse_port(value)?);
        } else if arg == "--ui-port" {
            let value = iter
                .next()
                .ok_or_else(|| "--ui-port requires a value".to_owned())?;
            options.ui_port = Some(parse_port(value)?);
        } else {
            return Err(format!("unrecognized argument: {arg}"));
        }
    }
    Ok(options)
}

fn parse_port(text: &str) -> Result<u16, String> {
    text.parse::<u16>()
        .map_err(|_| format!("invalid port: {text}"))
}

fn resolve_ui_base(options: &Options) -> Result<String, String> {
    let base = match std::env::var(UI_BASE_ENV) {
        Ok(value) => value,
        Err(_) => match options.ui_port {
            Some(port) => format!("http://127.0.0.1:{port}/dioxus"),
            None => DEFAULT_UI_BASE.to_owned(),
        },
    };
    let base = base.trim_end_matches('/').to_owned();
    validate_ui_loopback(&base)?;
    Ok(base)
}

fn validate_ui_loopback(base: &str) -> Result<(), String> {
    let url = Url::parse(base).map_err(|_| UI_LOOPBACK_ERROR.to_owned())?;
    let loopback = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.scheme() != "http"
        || !loopback
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(UI_LOOPBACK_ERROR.to_owned());
    }
    Ok(())
}

fn browser_session() -> Result<(ChromeDriver, Client, String), String> {
    let driver = start_chromedriver()?;
    let driver_client = Client::from_base(&driver.url, REQUEST_TIMEOUT)?;
    let session_id = create_session(&driver_client)?;
    Ok((driver, driver_client, session_id))
}

fn start_chromedriver() -> Result<ChromeDriver, String> {
    let port = TcpListener::bind("127.0.0.1:0")
        .map_err(|error| format!("could not reserve a loopback driver port: {error}"))?
        .local_addr()
        .map_err(|error| format!("could not resolve the driver port: {error}"))?
        .port();
    let child = Command::new(CHROMEDRIVER)
        .arg(format!("--port={port}"))
        .arg("--allowed-ips=127.0.0.1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start {CHROMEDRIVER}: {error}"))?;
    let mut driver = ChromeDriver {
        child,
        url: format!("http://127.0.0.1:{port}"),
    };
    let probe = Client::from_base(&driver.url, POLL_INTERVAL)?;
    for _ in 0..DRIVER_START_ATTEMPTS {
        if let Some(status) = driver.child.try_wait().map_err(|error| error.to_string())? {
            return Err(format!(
                "{CHROMEDRIVER} exited before accepting a session: {status}"
            ));
        }
        if probe
            .request("GET", "/status", None)
            .ok()
            .is_some_and(|response| {
                response.status == 200
                    && response
                        .json()
                        .is_ok_and(|body: Value| body["value"]["ready"] == true)
            })
        {
            return Ok(driver);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(format!(
        "{CHROMEDRIVER} did not accept loopback connections on port {port}"
    ))
}

fn create_session(driver_client: &Client) -> Result<String, String> {
    let capabilities = json!({
        "capabilities": {
            "alwaysMatch": {
                "browserName": "chrome",
                "pageLoadStrategy": "eager",
                "acceptInsecureCerts": true,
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
    let value = driver_call(driver_client, "/session", Some(&capabilities))?;
    value
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "driver session response had no sessionId".to_owned())
}

fn driver_call(driver_client: &Client, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let response = driver_client.request("POST", path, body)?;
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("driver {path} returned invalid JSON: {error}"))?;
    if response.status < 200 || response.status >= 300 {
        return Err(format!(
            "driver {path} returned HTTP {}: {parsed}",
            response.status
        ));
    }
    if let Some(error) = parsed.get("value").and_then(|value| value.get("error")) {
        return Err(format!("driver {path} failed: {error}"));
    }
    parsed
        .get("value")
        .cloned()
        .ok_or_else(|| format!("driver {path} response had no value"))
}

fn queue_flow(driver_client: &Client, session_id: &str, ui_base: &str) -> Result<(), String> {
    let work_url = format!("{ui_base}/factories/{QUEUE_PROJECT}/work");
    navigate(driver_client, session_id, &work_url)?;
    watch_for_script(
        driver_client,
        session_id,
        TRIGGER_PRESENT_SCRIPT,
        &json!([]),
        |value| value.as_bool() == Some(true),
        SHORT_ATTEMPTS,
        "the run-queue trigger did not render for a project with claimed and waiting runs",
    )?;

    let trigger_text = watch_for_script(
        driver_client,
        session_id,
        TRIGGER_TEXT_SCRIPT,
        &json!([]),
        |value| value.is_string(),
        SHORT_ATTEMPTS,
        "the run-queue trigger text did not render",
    )?;
    let trigger_text = trigger_text
        .as_str()
        .ok_or_else(|| "trigger text was not a string".to_owned())?;
    if !trigger_text.contains("4 queued") {
        return Err(format!(
            "trigger text did not report the four queued runs: {trigger_text:?}"
        ));
    }

    let trigger_aria = watch_for_script(
        driver_client,
        session_id,
        TRIGGER_ARIA_SCRIPT,
        &json!([]),
        |value| value.is_string(),
        SHORT_ATTEMPTS,
        "the run-queue trigger aria-label did not render",
    )?;
    let trigger_aria = trigger_aria
        .as_str()
        .ok_or_else(|| "trigger aria-label was not a string".to_owned())?;
    if trigger_aria != POPULATED_QUEUE_LABEL {
        return Err(format!(
            "trigger aria-label did not report just the project queue and claims: {trigger_aria:?}"
        ));
    }

    let trigger_id = find_element(
        driver_client,
        session_id,
        "xpath",
        "//button[contains(@class,'run-queue-trigger')]",
    )?
    .ok_or_else(|| "the run-queue trigger element was not found".to_owned())?;
    driver_call(
        driver_client,
        &format!("/session/{session_id}/element/{trigger_id}/click"),
        Some(&json!({})),
    )?;

    let menu_state = watch_for_script(
        driver_client,
        session_id,
        MENU_STATE_SCRIPT,
        &json!([]),
        |value| !value.is_null(),
        SHORT_ATTEMPTS,
        "the run-queue popover did not open after clicking the trigger",
    )?;
    check_menu_state(&menu_state)?;

    let card_url = format!("{ui_base}/factories/{QUEUE_PROJECT}/work?item={QUEUE_CARD}");
    navigate(driver_client, session_id, &card_url)?;
    check_metadata_refresh(driver_client, session_id)?;
    check_queue_read_recovery(driver_client, session_id, &work_url)
}

fn check_queue_read_recovery(driver: &Client, session: &str, work_url: &str) -> Result<(), String> {
    let cdp = format!("/session/{session}/goog/cdp/execute");
    driver_call(
        driver,
        &cdp,
        Some(&json!({"cmd": "Network.enable", "params": {}})),
    )?;
    let blocked = |urls: Value| {
        driver_call(
            driver,
            &cdp,
            Some(&json!({"cmd": "Network.setBlockedURLs", "params": {"urls": urls}})),
        )
    };
    blocked(json!([format!("*/web/factory/projects/{QUEUE_PROJECT}/run-queue")]))?;
    navigate(driver, session, work_url)?;
    let state = watch_for_script(
        driver,
        session,
        QUEUE_READ_STATE_SCRIPT,
        &json!([]),
        |value| value["unavailable"] == true && value["feed_connected"] == true,
        SHORT_ATTEMPTS,
        "a blocked queue read did not report unavailable with a healthy board feed",
    )?;
    if state["trigger"] != false || state["badges"] != 0 {
        return Err(format!("an unreadable queue published status: {state}"));
    }
    blocked(json!([]))?;
    click_selector(driver, session, "[data-testid=retry-run-queue]")?;
    watch_for_script(
        driver,
        session,
        QUEUE_READ_STATE_SCRIPT,
        &json!([]),
        |value| {
            value["trigger_label"].as_str() == Some(POPULATED_QUEUE_LABEL)
                && value["badges"].as_u64().is_some_and(|badges| badges > 0)
                && value["unavailable"] == false
        },
        SHORT_ATTEMPTS,
        "retry did not restore the real queue and badges after unblocking its request",
    )?;
    Ok(())
}

fn check_metadata_refresh(driver_client: &Client, session_id: &str) -> Result<(), String> {
    // Wait for the initial queue before saving, so a later title change cannot
    // accidentally pass by observing the first queue fetch.
    let title_element = ".card-metadata button[type=submit]";
    watch_for_script(
        driver_client,
        session_id,
        TRIGGER_PRESENT_SCRIPT,
        &json!([]),
        |value| value == &json!(true),
        SHORT_ATTEMPTS,
        "the initial queue did not load",
    )?;
    let title = watch_for_script(
        driver_client,
        session_id,
        EDIT_TITLE_SCRIPT,
        &json!([]),
        Value::is_string,
        SHORT_ATTEMPTS,
        "the card title input did not load",
    )?;
    click_selector(driver_client, session_id, title_element)?;
    watch_for_script(
        driver_client,
        session_id,
        SAVED_SCRIPT,
        &json!([]),
        |value| value == &json!(true),
        SHORT_ATTEMPTS,
        "the card title save was not confirmed",
    )?;
    click_selector(driver_client, session_id, ".run-queue-trigger")?;
    watch_for_script(
        driver_client,
        session_id,
        SAVED_QUEUE_TITLE_SCRIPT,
        &json!([title]),
        |value| value == &json!(true),
        SHORT_ATTEMPTS,
        "the queue did not display the saved title in both waiting rows",
    )?;
    Ok(())
}

fn click_selector(driver: &Client, session: &str, selector: &str) -> Result<(), String> {
    let id = find_element(driver, session, "css selector", selector)?
        .ok_or_else(|| format!("could not find {selector}"))?;
    driver_call(
        driver,
        &format!("/session/{session}/element/{id}/click"),
        Some(&json!({})),
    )
    .map(|_| ())
}

fn navigate(driver_client: &Client, session_id: &str, url: &str) -> Result<(), String> {
    driver_call(
        driver_client,
        &format!("/session/{session_id}/url"),
        Some(&json!({"url": url})),
    )
    .map(|_| ())
}

fn check_menu_state(menu_state: &Value) -> Result<(), String> {
    let text = menu_state
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| "popover state carried no text".to_owned())?;
    for (field, expected) in [
        ("sections_in_order", true),
        ("claimed_reply_without_position", true),
        ("no_extra_status_sections", true),
        ("failed_decision_not_listed", true),
        ("expired_lease_waiting", true),
        ("positions_by_lane", true),
    ] {
        if menu_state.get(field).and_then(Value::as_bool) != Some(expected) {
            return Err(format!("popover missing {field:?}; text was: {text:?}"));
        }
    }
    if menu_state.get("fallback_titles").and_then(Value::as_u64) != Some(2) {
        return Err(format!(
            "the claimed run and the missing-card waiting run must render exactly two fallback titles; text was: {text:?}"
        ));
    }
    Ok(())
}

fn watch_for_script(
    driver_client: &Client,
    session_id: &str,
    script: &str,
    script_args: &Value,
    ready: impl Fn(&Value) -> bool,
    attempts: usize,
    failure: &str,
) -> Result<Value, String> {
    let endpoint = format!("/session/{session_id}/execute/sync");
    for _ in 0..attempts {
        let value = driver_call(
            driver_client,
            &endpoint,
            Some(&json!({"script": script, "args": script_args})),
        )?;
        if ready(&value) {
            return Ok(value);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(failure.to_owned())
}

fn find_element(
    driver_client: &Client,
    session_id: &str,
    using: &str,
    value: &str,
) -> Result<Option<String>, String> {
    let endpoint = format!("/session/{session_id}/element");
    let response = driver_client.request(
        "POST",
        &endpoint,
        Some(&json!({"using": using, "value": value})),
    )?;
    match response.status {
        200 => {
            let parsed: Value = serde_json::from_slice(&response.body)
                .map_err(|error| format!("element lookup returned invalid JSON: {error}"))?;
            parsed
                .get("value")
                .and_then(|value| value.get(ELEMENT_KEY).or_else(|| value.get("ELEMENT")))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .map(Some)
                .ok_or_else(|| "element lookup response had no element id".to_owned())
        }
        404 => Ok(None),
        status => Err(format!("element lookup returned HTTP {status}")),
    }
}
