//! Drives the factory verification settings page in headless Chromium through
//! W3C `WebDriver`, asserts the review certificate and the terminal approval
//! UI, and collects browser console plus HTTP network diagnostics. Mutations
//! are restricted to an opted-in disposable DB behind the
//! `SCARLETT_DISPOSABLE_DB=1` gate.
//!
//! The server needs `SCARLETT_VERIFICATION_CLI` and `SCARLETT_VERIFICATION_ROOT`.

use std::collections::HashMap;
use std::io::Read as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use url::Url;

use crate::browser::{Browser, Fault, Read, parse_port, ready, resolve_ui_base, watch};
use crate::client::{Client, require_disposable};

const DEFAULT_API_BASE: &str = "http://127.0.0.1:4112";
const API_BASE_ENV: &str = "SCARLETT_API_BASE_URL";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const SHORT_ATTEMPTS: usize = 300;

const LONG_ATTEMPTS: usize = 2400;
const PROJECTS_PATH: &str = "/web/factory/projects";
const REVIEW_SUFFIX: &str = "/web/verification/review";
const HEADING_TEXT: &str = "Factory verification";
const WORKSPACE_TEXT: &str = "verified factory workspace";
const APPROVED_TEXT: &str = "9 of 9 reviewers approved";
const DIGEST_TEXT: &str = "workspace digest:";
const APPROVED_HEADING: &str = "Approved";
const REVIEW_BUTTON_TEXT: &str = "Run verification review";
const EXPECTED_REVIEWERS: u64 = 9;
const HEX_DIGITS: &[u8] = b"0123456789abcdef";

const HEADINGS: &str = "h1, h2, h3, h4, h5, h6";

struct Options {
    api_port: Option<u16>,
    ui_port: Option<u16>,
}

#[derive(Default)]
struct Diagnostics {
    console_errors: Vec<String>,
    network_errors: Vec<String>,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let options = parse_args(args)?;
    require_disposable()?;
    let api = Client::from_base(&resolve_api_base(&options), REQUEST_TIMEOUT)?;
    let ui_base = resolve_ui_base(options.ui_port)?;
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
    let browser = match Browser::start() {
        Ok(browser) => browser,
        Err(error) => {
            failures.push(format!("Project setup failed: {error}"));
            return;
        }
    };
    let mut events = Vec::new();
    match ui_flow(&browser, ui_base, project_id, &mut events) {
        Ok(()) => {
            println!("PASS verification review returned approved certificate (9/9 reviewers)")
        }
        Err(error) => failures.push(format!("UI flow: {error}")),
    }
    match collect_diagnostics(&browser, events) {
        Ok(found) => *diagnostics = found,
        Err(error) => failures.push(format!("Browser diagnostics failed: {error}")),
    }
    if let Err(error) = browser.close() {
        failures.push(format!("Browser session cleanup failed: {error}"));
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

fn resolve_api_base(options: &Options) -> String {
    match std::env::var(API_BASE_ENV) {
        Ok(value) => strip_trailing_slashes(&value),
        Err(_) => match options.api_port {
            Some(port) => format!("http://127.0.0.1:{port}"),
            None => DEFAULT_API_BASE.to_owned(),
        },
    }
}

fn strip_trailing_slashes(text: &str) -> String {
    text.trim_end_matches('/').to_owned()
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

fn ui_flow(
    browser: &Browser,
    ui_base: &str,
    project_id: &str,
    events: &mut Vec<Value>,
) -> Result<(), String> {
    browser.navigate(&format!(
        "{ui_base}/factories/{project_id}/settings/verification"
    ))?;
    watch(
        SHORT_ATTEMPTS,
        "Factory verification heading did not render",
        || ready(heading_count(browser, HEADING_TEXT)? > 0),
    )?;
    watch(
        SHORT_ATTEMPTS,
        "Verified Factory workspace text did not render",
        || page_shows(browser, WORKSPACE_TEXT),
    )?;
    events.extend(browser.network_events()?);
    let before_click = events.len();
    let button = format!("//button[normalize-space(.)='{REVIEW_BUTTON_TEXT}']");
    watch(
        SHORT_ATTEMPTS,
        "the review button did not appear within 30 s",
        || {
            let buttons = browser.all_by_xpath(&button)?;
            browser.click(buttons.first().ok_or(Fault::NotReady)?)
        },
    )?;
    let (status, body) = watch(
        LONG_ATTEMPTS,
        "no POST /web/verification/review response was captured",
        || {
            events.extend(browser.network_events()?);
            review_response(browser, events.get(before_click..).unwrap_or_default())
        },
    )?;
    check_review_result(status, &body)?;
    watch(
        LONG_ATTEMPTS,
        "9 of 9 reviewers approved text did not render",
        || page_shows(browser, APPROVED_TEXT),
    )?;
    watch(
        SHORT_ATTEMPTS,
        "Workspace digest text did not render",
        || page_shows(browser, DIGEST_TEXT),
    )?;
    watch(
        SHORT_ATTEMPTS,
        "certificate did not show exactly one Approved heading",
        || ready(heading_count(browser, APPROVED_HEADING)? == 1),
    )
}

fn page_shows(browser: &Browser, text: &str) -> Read<()> {
    let body = browser.one("body")?;
    ready(browser.rendered_text(&body)?.to_lowercase().contains(text))
}

fn heading_count(browser: &Browser, text: &str) -> Read<usize> {
    let mut count = 0;
    for heading in browser.all(HEADINGS)? {
        if browser.text_content(&heading)?.trim() == text {
            count += 1;
        }
    }
    Ok(count)
}

fn review_response(browser: &Browser, events: &[Value]) -> Read<(u64, String)> {
    let request = events
        .iter()
        .rev()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .map(|event| &event["params"])
        .find(|params| {
            params["request"]["method"] == "POST"
                && params["request"]["url"]
                    .as_str()
                    .and_then(|url| Url::parse(url).ok())
                    .is_some_and(|url| url.path().ends_with(REVIEW_SUFFIX))
        })
        .map(|params| &params["requestId"])
        .ok_or(Fault::NotReady)?;
    let find = |method: &str| {
        events
            .iter()
            .find(|event| event["method"] == method && &event["params"]["requestId"] == request)
    };
    if let Some(failure) = find("Network.loadingFailed") {
        return Err(Fault::Failed(format!("review POST failed: {failure}")));
    }
    find("Network.loadingFinished").ok_or(Fault::NotReady)?;
    let status = find("Network.responseReceived")
        .and_then(|event| event["params"]["response"]["status"].as_u64())
        .ok_or(Fault::NotReady)?;
    let body = browser.devtools("Network.getResponseBody", &json!({"requestId": request}))?;
    match (body["body"].as_str(), body["base64Encoded"].as_bool()) {
        (Some(text), Some(false)) => Ok((status, text.to_owned())),
        _ => Err(Fault::Failed(
            "review response body was not captured".to_owned(),
        )),
    }
}

fn check_review_result(status: u64, text: &str) -> Result<(), String> {
    if status != 200 {
        return Err(format!("review POST returned status {status}: {text}"));
    }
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
        .ok_or_else(|| format!("review response has no certificate: {body}"))?;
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

fn collect_diagnostics(browser: &Browser, mut events: Vec<Value>) -> Result<Diagnostics, String> {
    events.extend(browser.network_events()?);
    Ok(Diagnostics {
        console_errors: console_errors(&browser.log("browser")?),
        network_errors: network_errors(&events),
    })
}

fn console_errors(entries: &[Value]) -> Vec<String> {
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
    errors
}

fn network_errors(events: &[Value]) -> Vec<String> {
    let mut requests: HashMap<String, (String, String)> = HashMap::new();
    let mut errors: Vec<String> = Vec::new();
    for cdp in events {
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
    errors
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
