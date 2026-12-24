use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use url::{Host, Url};

use crate::client::Client;

const CHROMEDRIVER: &str = "/usr/bin/chromedriver";
const CHROMIUM: &str = "/usr/bin/chromium";
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const DEFAULT_UI_BASE: &str = "http://127.0.0.1:3000/dioxus";
const UI_BASE_ENV: &str = "SCARLETT_UI_BASE_URL";
const UI_LOOPBACK_ERROR: &str =
    "Refusing non-loopback URL; UI and API must use localhost/127.0.0.1.";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const DRIVER_START_ATTEMPTS: usize = 100;
const CONTROL: &str = "\u{e009}";
const RELEASE_MODIFIERS: &str = "\u{e000}";

pub(crate) enum Fault {
    NotReady,
    Failed(String),
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::NotReady => "the page element disappeared or is not there".to_owned(),
            Fault::Failed(message) => message,
        }
    }
}

pub(crate) type Read<T> = Result<T, Fault>;

pub(crate) fn ready(condition: bool) -> Read<()> {
    if condition {
        Ok(())
    } else {
        Err(Fault::NotReady)
    }
}

pub(crate) struct Element(String);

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

pub(crate) struct Browser {
    driver: Client,
    session: String,
    closed: bool,
    _process: ChromeDriver,
}

impl Drop for Browser {
    fn drop(&mut self) {
        if !self.closed {
            drop(self.end_session());
        }
    }
}

impl Browser {
    pub(crate) fn start() -> Result<Self, String> {
        let process = start_chromedriver()?;
        let driver = Client::from_base(&process.url, REQUEST_TIMEOUT)?;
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
        let created = call(&driver, "POST", "/session", Some(&capabilities))?;
        let session = created
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "driver session response had no sessionId".to_owned())?;
        Ok(Self {
            driver,
            session,
            closed: false,
            _process: process,
        })
    }

    pub(crate) fn close(mut self) -> Result<(), String> {
        self.closed = true;
        self.end_session()
    }

    fn end_session(&self) -> Result<(), String> {
        self.request("DELETE", "", None)
            .map(|_| ())
            .map_err(|fault| format!("session delete failed: {}", String::from(fault)))
    }

    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Read<Value> {
        call(
            &self.driver,
            method,
            &format!("/session/{}{path}", self.session),
            body,
        )
    }

    pub(crate) fn navigate(&self, url: &str) -> Result<(), String> {
        self.request("POST", "/url", Some(&json!({"url": url})))
            .map(|_| ())
            .map_err(String::from)
    }

    pub(crate) fn log(&self, kind: &str) -> Result<Vec<Value>, String> {
        match self
            .request("POST", "/log", Some(&json!({"type": kind})))
            .map_err(String::from)?
        {
            Value::Array(entries) => Ok(entries),
            _ => Err(format!("driver {kind} log was not a list")),
        }
    }

    pub(crate) fn network_events(&self) -> Result<Vec<Value>, String> {
        Ok(self
            .log("performance")?
            .iter()
            .filter_map(|entry| entry.get("message").and_then(Value::as_str))
            .filter_map(|message| serde_json::from_str::<Value>(message).ok())
            .filter_map(|mut event| event.get_mut("message").map(Value::take))
            .collect())
    }

    pub(crate) fn devtools(&self, command: &str, params: &Value) -> Read<Value> {
        self.request(
            "POST",
            "/goog/cdp/execute",
            Some(&json!({"cmd": command, "params": params})),
        )
    }

    pub(crate) fn all(&self, css: &str) -> Read<Vec<Element>> {
        self.lookup("", "css selector", css)
    }

    pub(crate) fn all_by_xpath(&self, xpath: &str) -> Read<Vec<Element>> {
        self.lookup("", "xpath", xpath)
    }

    pub(crate) fn all_in(&self, parent: &Element, css: &str) -> Read<Vec<Element>> {
        self.lookup(&format!("/element/{}", parent.0), "css selector", css)
    }

    pub(crate) fn one(&self, css: &str) -> Read<Element> {
        first(self.all(css)?)
    }

    pub(crate) fn one_in(&self, parent: &Element, css: &str) -> Read<Element> {
        first(self.all_in(parent, css)?)
    }

    pub(crate) fn children(&self, parent: &Element) -> Read<Vec<Element>> {
        self.lookup(&format!("/element/{}", parent.0), "xpath", "./*")
    }

    pub(crate) fn next_sibling(&self, element: &Element) -> Read<Option<Element>> {
        Ok(self
            .lookup(
                &format!("/element/{}", element.0),
                "xpath",
                "following-sibling::*[1]",
            )?
            .into_iter()
            .next())
    }

    fn lookup(&self, scope: &str, using: &str, value: &str) -> Read<Vec<Element>> {
        let found = self.request(
            "POST",
            &format!("{scope}/elements"),
            Some(&json!({"using": using, "value": value})),
        )?;
        found
            .as_array()
            .ok_or_else(|| "element lookup response was not a list".to_owned())?
            .iter()
            .map(|entry| {
                entry
                    .get(ELEMENT_KEY)
                    .and_then(Value::as_str)
                    .map(|id| Element(id.to_owned()))
                    .ok_or_else(|| {
                        Fault::Failed("element lookup response had no element id".to_owned())
                    })
            })
            .collect()
    }

    pub(crate) fn rendered_text(&self, element: &Element) -> Read<String> {
        self.required_string(element, "text")
    }

    pub(crate) fn text_content(&self, element: &Element) -> Read<String> {
        self.required_string(element, "property/textContent")
    }

    pub(crate) fn value(&self, element: &Element) -> Read<String> {
        self.required_string(element, "property/value")
    }

    pub(crate) fn attribute(&self, element: &Element, name: &str) -> Read<Option<String>> {
        self.nullable_string(element, &format!("attribute/{name}"))
    }

    fn required_string(&self, element: &Element, what: &str) -> Read<String> {
        match self.request("GET", &format!("/element/{}/{what}", element.0), None)? {
            Value::String(text) => Ok(text),
            other => Err(Fault::Failed(format!(
                "driver element {what} response was not a string: {other}"
            ))),
        }
    }

    fn nullable_string(&self, element: &Element, what: &str) -> Read<Option<String>> {
        match self.request("GET", &format!("/element/{}/{what}", element.0), None)? {
            Value::String(text) => Ok(Some(text)),
            Value::Null => Ok(None),
            other => Err(Fault::Failed(format!(
                "driver element {what} response was not a string or null: {other}"
            ))),
        }
    }

    pub(crate) fn click(&self, element: &Element) -> Read<()> {
        self.request(
            "POST",
            &format!("/element/{}/click", element.0),
            Some(&json!({})),
        )
        .map(|_| ())
    }

    pub(crate) fn replace_text(&self, element: &Element, text: &str) -> Read<()> {
        self.request(
            "POST",
            &format!("/element/{}/value", element.0),
            Some(&json!({"text": format!("{CONTROL}a{RELEASE_MODIFIERS}{text}")})),
        )
        .map(|_| ())
    }
}

fn first(elements: Vec<Element>) -> Read<Element> {
    elements.into_iter().next().ok_or(Fault::NotReady)
}

pub(crate) fn watch<T>(
    attempts: usize,
    failure: &str,
    mut read: impl FnMut() -> Read<T>,
) -> Result<T, String> {
    for _ in 0..attempts {
        match read() {
            Ok(value) => return Ok(value),
            Err(Fault::NotReady) => std::thread::sleep(POLL_INTERVAL),
            Err(Fault::Failed(message)) => return Err(message),
        }
    }
    Err(failure.to_owned())
}

fn call(driver: &Client, method: &str, path: &str, body: Option<&Value>) -> Read<Value> {
    let response = driver.request(method, path, body)?;
    let mut parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("driver {path} returned invalid JSON: {error}"))?;
    if let Some(error) = parsed.pointer("/value/error") {
        return Err(match error.as_str() {
            Some("stale element reference" | "no such element") => Fault::NotReady,
            _ => Fault::Failed(format!("driver {path} returned error {error}: {parsed}")),
        });
    }
    if !(200..300).contains(&response.status) {
        return Err(Fault::Failed(format!(
            "driver {path} returned HTTP {}: {parsed}",
            response.status
        )));
    }
    parsed
        .get_mut("value")
        .map(Value::take)
        .ok_or_else(|| Fault::Failed(format!("driver {path} response had no value")))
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

pub(crate) fn parse_port(text: &str) -> Result<u16, String> {
    text.parse::<u16>()
        .map_err(|_| format!("invalid port: {text}"))
}

pub(crate) fn resolve_ui_base(port: Option<u16>) -> Result<String, String> {
    let base = match (std::env::var(UI_BASE_ENV), port) {
        (Ok(value), _) => value,
        (Err(_), Some(port)) => format!("http://127.0.0.1:{port}/dioxus"),
        (Err(_), None) => DEFAULT_UI_BASE.to_owned(),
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
