//! Port of `rust/tools/smoke-verification-ui.py`: drives the factory
//! verification settings page in headless Chromium through W3C `WebDriver`
//! (`ChromeDriver` on an owned loopback port), asserts the review certificate
//! and the terminal approval UI, and collects browser console plus HTTP
//! network diagnostics. Mutations are restricted to an opted-in disposable
//! DB behind the `SCARLETT_DISPOSABLE_DB=1` gate.
//!
//! Deviations from the Python original, all forced by the crate:
//! - loopback bases are http-only (`client.rs` convention); Python also took https.
//! - project create/delete assert exact statuses (201/204) per crate convention.
//! - console errors come from the `ChromeDriver` browser log (levels ERROR and
//!   SEVERE, standing in for `Playwright` console "error" and pageerror);
//!   network failures come from the performance log CDP events
//!   (`Network.loadingFailed` for requestfailed, `Network.responseReceived` >= 400).
//! - the review response body is captured by a `window.fetch` hook injected
//!   before the click; the web app talks fetch through `gloo_net`.

use std::collections::HashMap;
use std::io::Read as _;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use url::{Host, Url};

use crate::client::{Client, require_disposable};

const CHROMEDRIVER: &str = "/usr/bin/chromedriver";
const CHROMIUM: &str = "/usr/bin/chromium";
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const DEFAULT_API_BASE: &str = "http://127.0.0.1:4112";
const DEFAULT_UI_BASE: &str = "http://127.0.0.1:3000/dioxus";
const API_BASE_ENV: &str = "SCARLETT_API_BASE_URL";
const UI_BASE_ENV: &str = "SCARLETT_UI_BASE_URL";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 30 seconds at the poll interval; matches the Python 30 s waits.
const SHORT_ATTEMPTS: usize = 300;
/// 240 seconds at the poll interval; matches the Python 240 s waits.
const LONG_ATTEMPTS: usize = 2400;
const DRIVER_START_ATTEMPTS: usize = 100;
const PROJECTS_PATH: &str = "/web/factory/projects";
const REVIEW_SUFFIX: &str = "/web/verification/review";
const HEADING_TEXT: &str = "Factory verification";
const WORKSPACE_TEXT: &str = "verified factory workspace";
const APPROVED_TEXT: &str = "9 of 9 reviewers approved";
const DIGEST_TEXT: &str = "workspace digest:";
const APPROVED_HEADING: &str = "Approved";
const REVIEW_BUTTON_TEXT: &str = "Run verification review";
const EXPECTED_REVIEWERS: u64 = 9;
const UI_LOOPBACK_ERROR: &str =
    "Refusing non-loopback URL; UI and API must use localhost/127.0.0.1.";
const HEX_DIGITS: &[u8] = b"0123456789abcdef";

const TEXT_CONTAINS_SCRIPT: &str =
    "return document.body ? document.body.innerText.toLowerCase().includes(arguments[0]) : false;";
const HEADING_PRESENT_SCRIPT: &str = "return [...document.querySelectorAll('h1, h2, h3, h4, h5, h6')].some(node => node.textContent.trim() === arguments[0]);";
fn approved_heading_count_script() -> String {
    format!(
        "let count = 0; for (const node of document.querySelectorAll('h1, h2, h3, h4, h5, h6')) {{ if (node.textContent.trim() === '{APPROVED_HEADING}') {{ count += 1; }} }} return count;"
    )
}
const REVIEW_RESPONSE_SCRIPT: &str = "const list = window.__smokeResponses || []; for (let index = list.length - 1; index >= 0; index -= 1) { const entry = list[index]; if (entry && entry.method === 'POST' && String(entry.url).endsWith(arguments[0])) { return entry; } } return null;";
const FETCH_HOOK_SCRIPT: &str = r"
window.__smokeResponses = [];
const suffix = arguments[0];
const originalFetch = window.fetch;
window.fetch = function(input, init) {
    const url = new URL(input instanceof Request ? input.url : String(input), location.href);
    const method = String(init?.method ?? (input instanceof Request ? input.method : 'GET')).toUpperCase();
    return originalFetch.call(this, input, init).then(response => {
        if (method === 'POST' && url.pathname.endsWith(suffix)) {
            response.clone().text().then(text => {
                window.__smokeResponses.push({url: url.pathname, method, status: response.status, text});
            }, () => {});
        }
        return response;
    });
};
return true;
";

struct Options {
    api_port: Option<u16>,
    ui_port: Option<u16>,
}

#[derive(Default)]
struct Diagnostics {
    console_errors: Vec<String>,
    network_errors: Vec<String>,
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
    let api = Client::from_base(&resolve_api_base(&options), REQUEST_TIMEOUT)?;
    let ui_base = resolve_ui_base(&options)?;
    let name = smoke_name()?;
    let mut failures: Vec<String> = Vec::new();
    let mut diagnostics = Diagnostics::default();
    match create_project(&api, &name) {
        Ok(project_id) => {
            run_browser_project(&ui_base, &project_id, &mut failures, &mut diagnostics);
            match delete_project(&api, &project_id) {
                Ok(()) => println!("PASS cleanup deleted smoke project {project_id}"),
                Err(error) => failures.push(format!(
                    "Cleanup failed for owned project {project_id}: {error}"
                )),
            }
        }
        Err(error) => failures.push(format!("Project setup failed: {error}")),
    }
    summarize(failures, &diagnostics)
}

fn summarize(mut failures: Vec<String>, diagnostics: &Diagnostics) -> Result<(), String> {
    if !diagnostics.console_errors.is_empty() {
        failures.push(format!(
            "Browser console errors: {:?}",
            diagnostics.console_errors
        ));
    }
    if !diagnostics.network_errors.is_empty() {
        failures.push(format!(
            "Browser HTTP/network errors: {:?}",
            diagnostics.network_errors
        ));
    }
    if failures.is_empty() {
        println!("PASS no browser console or HTTP/network errors");
        Ok(())
    } else {
        Err(failures.join("\nFAIL "))
    }
}

fn run_browser_project(
    ui_base: &str,
    project_id: &str,
    failures: &mut Vec<String>,
    diagnostics: &mut Diagnostics,
) {
    match browser_session() {
        Err(error) => failures.push(format!("Project setup failed: {error}")),
        Ok((_driver, driver_client, session_id)) => {
            match ui_flow(&driver_client, &session_id, ui_base, project_id) {
                Ok(()) => {
                    println!(
                        "PASS verification review returned approved certificate (9/9 reviewers)"
                    );
                }
                Err(error) => failures.push(format!("UI flow: {error}")),
            }
            match collect_diagnostics(&driver_client, &session_id) {
                Ok(found) => *diagnostics = found,
                Err(error) => failures.push(format!("Browser diagnostics failed: {error}")),
            }
            if let Err(error) = delete_session(&driver_client, &session_id) {
                failures.push(format!("Browser session cleanup failed: {error}"));
            }
        }
    }
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        api_port: None,
        ui_port: None,
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--port=") {
            options.api_port = Some(parse_port(value)?);
        } else if arg == "--port" {
            let value = iter
                .next()
                .ok_or_else(|| "--port requires a value".to_owned())?;
            options.api_port = Some(parse_port(value)?);
        } else if let Some(value) = arg.strip_prefix("--ui-port=") {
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

fn resolve_api_base(options: &Options) -> String {
    match std::env::var(API_BASE_ENV) {
        Ok(value) => strip_trailing_slashes(&value),
        Err(_) => match options.api_port {
            Some(port) => format!("http://127.0.0.1:{port}"),
            None => DEFAULT_API_BASE.to_owned(),
        },
    }
}

fn resolve_ui_base(options: &Options) -> Result<String, String> {
    let base = match std::env::var(UI_BASE_ENV) {
        Ok(value) => value,
        Err(_) => match options.ui_port {
            Some(port) => format!("http://127.0.0.1:{port}/dioxus"),
            None => DEFAULT_UI_BASE.to_owned(),
        },
    };
    let base = strip_trailing_slashes(&base);
    validate_ui_loopback(&base)?;
    Ok(base)
}

fn strip_trailing_slashes(text: &str) -> String {
    text.trim_end_matches('/').to_owned()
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

fn hex_byte(byte: u8) -> String {
    let high = HEX_DIGITS
        .get(usize::from(byte >> 4))
        .map_or('0', |digit| char::from(*digit));
    let low = HEX_DIGITS
        .get(usize::from(byte & 0x0f))
        .map_or('0', |digit| char::from(*digit));
    format!("{high}{low}")
}

fn smoke_name() -> Result<String, String> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("clock is before the epoch: {error}"))?
        .as_secs();
    let mut bytes = [0u8; 3];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| format!("could not read urandom: {error}"))?;
    let suffix = bytes.iter().map(|byte| hex_byte(*byte)).collect::<String>();
    Ok(format!("UI verification smoke {seconds}-{suffix}"))
}

fn create_project(api: &Client, name: &str) -> Result<String, String> {
    let response = api.request("POST", PROJECTS_PATH, Some(&json!({"name": name})))?;
    if response.status != 201 {
        return Err(format!(
            "POST {PROJECTS_PATH} expected 201, got {}",
            response.status
        ));
    }
    let value: Value = response.json()?;
    value
        .get("project")
        .and_then(|project| project.get("id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "project response missing id".to_owned())
}

fn delete_project(api: &Client, project_id: &str) -> Result<(), String> {
    let path = format!("{PROJECTS_PATH}/{project_id}");
    let response = api.request("DELETE", &path, None)?;
    if response.status != 204 {
        return Err(format!(
            "DELETE {path} expected 204, got {}",
            response.status
        ));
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

fn delete_session(driver_client: &Client, session_id: &str) -> Result<(), String> {
    let response = driver_client.request("DELETE", &format!("/session/{session_id}"), None)?;
    if response.status != 200 {
        return Err(format!("session delete returned HTTP {}", response.status));
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("session delete returned invalid JSON: {error}"))?;
    match parsed.get("value").and_then(|value| value.get("error")) {
        Some(error) => Err(format!("session delete failed: {error}")),
        None => Ok(()),
    }
}

fn ui_flow(
    driver_client: &Client,
    session_id: &str,
    ui_base: &str,
    project_id: &str,
) -> Result<(), String> {
    let url = format!("{ui_base}/factories/{project_id}/settings/verification");
    driver_call(
        driver_client,
        &format!("/session/{session_id}/url"),
        Some(&json!({"url": url})),
    )?;
    let ready_bool = |value: &Value| value.as_bool() == Some(true);
    watch_for_script(
        driver_client,
        session_id,
        HEADING_PRESENT_SCRIPT,
        &json!([HEADING_TEXT]),
        ready_bool,
        SHORT_ATTEMPTS,
        "Factory verification heading did not render",
    )?;
    watch_for_script(
        driver_client,
        session_id,
        TEXT_CONTAINS_SCRIPT,
        &json!([WORKSPACE_TEXT]),
        ready_bool,
        SHORT_ATTEMPTS,
        "Verified Factory workspace text did not render",
    )?;
    driver_call(
        driver_client,
        &format!("/session/{session_id}/execute/sync"),
        Some(&json!({"script": FETCH_HOOK_SCRIPT, "args": [REVIEW_SUFFIX]})),
    )?;
    click_review_button(driver_client, session_id)?;
    let response = watch_for_script(
        driver_client,
        session_id,
        REVIEW_RESPONSE_SCRIPT,
        &json!([REVIEW_SUFFIX]),
        |value| !value.is_null(),
        LONG_ATTEMPTS,
        "no POST /web/verification/review response was captured",
    )?;
    check_review_result(&response)?;
    watch_for_script(
        driver_client,
        session_id,
        TEXT_CONTAINS_SCRIPT,
        &json!([APPROVED_TEXT]),
        ready_bool,
        LONG_ATTEMPTS,
        "9 of 9 reviewers approved text did not render",
    )?;
    watch_for_script(
        driver_client,
        session_id,
        TEXT_CONTAINS_SCRIPT,
        &json!([DIGEST_TEXT]),
        ready_bool,
        SHORT_ATTEMPTS,
        "Workspace digest text did not render",
    )?;
    watch_for_script(
        driver_client,
        session_id,
        &approved_heading_count_script(),
        &json!([]),
        |value| value.as_u64() == Some(1),
        SHORT_ATTEMPTS,
        "certificate did not show exactly one Approved heading",
    )?;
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

fn click_review_button(driver_client: &Client, session_id: &str) -> Result<(), String> {
    for _ in 0..SHORT_ATTEMPTS {
        if let Some(element_id) = find_review_button(driver_client, session_id)? {
            let endpoint = format!("/session/{session_id}/element/{element_id}/click");
            driver_call(driver_client, &endpoint, Some(&json!({})))?;
            return Ok(());
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(format!(
        "review button '{REVIEW_BUTTON_TEXT}' did not appear within 30 s"
    ))
}

fn find_review_button(driver_client: &Client, session_id: &str) -> Result<Option<String>, String> {
    let xpath = format!("//button[normalize-space(.)='{REVIEW_BUTTON_TEXT}']");
    let endpoint = format!("/session/{session_id}/element");
    let response = driver_client.request(
        "POST",
        &endpoint,
        Some(&json!({"using": "xpath", "value": xpath})),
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
                .ok_or_else(|| "element lookup response had no element id".to_owned())
                .map(Some)
        }
        404 => Ok(None),
        status => Err(format!("element lookup returned HTTP {status}")),
    }
}

fn check_review_result(response: &Value) -> Result<(), String> {
    if response.get("status") != Some(&json!(200)) {
        return Err(format!("review POST returned status != 200: {response}"));
    }
    let text = response["text"]
        .as_str()
        .ok_or("review response body was not captured")?;
    let body: Value = serde_json::from_str(text)
        .map_err(|error| format!("review returned invalid JSON: {error}"))?;
    if body.get("enabled") != Some(&json!(true)) {
        return Err(format!("review disabled in response: {body}"));
    }
    if body.get("running") != Some(&json!(false)) {
        return Err(format!("review still running in response: {body}"));
    }
    let certificate = body
        .get("certificate")
        .ok_or_else(|| format!("review response has no certificate: {response}"))?;
    if !certificate.is_object() {
        return Err(format!(
            "review response certificate is not an object: {certificate}"
        ));
    }
    if certificate.get("approved") != Some(&json!(true)) {
        return Err(format!("review certificate not approved: {certificate}"));
    }
    let approved_reviewers = certificate
        .get("reviewers_approved")
        .and_then(Value::as_u64);
    let total_reviewers = certificate.get("reviewers_total").and_then(Value::as_u64);
    if approved_reviewers != Some(EXPECTED_REVIEWERS) || total_reviewers != Some(EXPECTED_REVIEWERS)
    {
        return Err(format!(
            "expected {EXPECTED_REVIEWERS}/{EXPECTED_REVIEWERS} reviewers: {certificate}"
        ));
    }
    Ok(())
}

fn collect_diagnostics(driver_client: &Client, session_id: &str) -> Result<Diagnostics, String> {
    Ok(Diagnostics {
        console_errors: collect_console_errors(driver_client, session_id)?,
        network_errors: collect_network_errors(driver_client, session_id)?,
    })
}

fn collect_console_errors(driver_client: &Client, session_id: &str) -> Result<Vec<String>, String> {
    let logs = driver_call(
        driver_client,
        &format!("/session/{session_id}/log"),
        Some(&json!({"type": "browser"})),
    )?;
    let entries = logs
        .as_array()
        .ok_or_else(|| "driver browser log was not a list".to_owned())?;
    let mut errors: Vec<String> = Vec::new();
    for entry in entries {
        let is_error = entry
            .get("level")
            .and_then(Value::as_str)
            .is_some_and(|level| matches!(level, "ERROR" | "SEVERE"));
        if !is_error {
            continue;
        }
        let message = entry
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| "<no message>".to_owned(), str::to_owned);
        let source = entry
            .get("source")
            .and_then(Value::as_str)
            .map_or_else(|| "<no source>".to_owned(), str::to_owned);
        errors.push(format!("{message} @ {source}"));
    }
    Ok(errors)
}

fn collect_network_errors(driver_client: &Client, session_id: &str) -> Result<Vec<String>, String> {
    let logs = driver_call(
        driver_client,
        &format!("/session/{session_id}/log"),
        Some(&json!({"type": "performance"})),
    )?;
    let entries = logs
        .as_array()
        .ok_or_else(|| "driver performance log was not a list".to_owned())?;
    let mut requests: HashMap<String, (String, String)> = HashMap::new();
    let mut errors: Vec<String> = Vec::new();
    for entry in entries {
        let Some(message) = entry.get("message").and_then(Value::as_str) else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<Value>(message) else {
            continue;
        };
        let Some(cdp) = event.get("message") else {
            continue;
        };
        let Some(method) = cdp.get("method").and_then(Value::as_str) else {
            continue;
        };
        let Some(params) = cdp.get("params") else {
            continue;
        };
        match method {
            "Network.requestWillBeSent" => {
                let request_id = params.get("requestId").and_then(Value::as_str);
                let request_method = params.pointer("/request/method").and_then(Value::as_str);
                let url = params.pointer("/request/url").and_then(Value::as_str);
                if let (Some(request_id), Some(request_method), Some(url)) =
                    (request_id, request_method, url)
                {
                    requests.insert(
                        request_id.to_owned(),
                        (request_method.to_owned(), url.to_owned()),
                    );
                }
            }
            "Network.responseReceived" => {
                let status = params.pointer("/response/status").and_then(Value::as_u64);
                let context =
                    request_context(&requests, params.get("requestId").and_then(Value::as_str));
                match status {
                    Some(status) if status >= 400 => errors.push(format!(
                        "HTTP {status} {}",
                        context_label(context, params, "/response/url")
                    )),
                    _ => {}
                }
            }
            "Network.loadingFailed" => {
                let context =
                    request_context(&requests, params.get("requestId").and_then(Value::as_str));
                let failure = params.get("errorText").and_then(Value::as_str).map_or_else(
                    || {
                        params
                            .get("type")
                            .and_then(Value::as_str)
                            .map_or_else(|| "<unknown failure>".to_owned(), str::to_owned)
                    },
                    str::to_owned,
                );
                errors.push(format!(
                    "{}: {failure}",
                    context_label(context, params, "/request/url")
                ));
            }
            _ => {}
        }
    }
    Ok(errors)
}

fn request_context<'a>(
    requests: &'a HashMap<String, (String, String)>,
    request_id: Option<&str>,
) -> Option<&'a (String, String)> {
    match request_id {
        Some(id) => requests.get(id),
        None => None,
    }
}

fn context_label(context: Option<&(String, String)>, params: &Value, url_field: &str) -> String {
    let method = context.map_or_else(
        || "<unknown method>".to_owned(),
        |(request_method, _)| request_method.clone(),
    );
    let url = match context.map(|(_, url)| url.clone()) {
        Some(url) => url,
        None => params
            .pointer(url_field)
            .and_then(Value::as_str)
            .map_or_else(|| "<unknown url>".to_owned(), str::to_owned),
    };
    format!("{method} {url}")
}
