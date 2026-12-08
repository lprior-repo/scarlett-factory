// UI native-only smoke test driver.
// Drives headless Chromium through ChromeDriver to capture which routes work
// in native-only mode. Outputs captured requests as JSONL.

#![forbid(unsafe_code)]

use reqwest::{blocking::Client, Method};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::io::Write as _;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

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
                "goog:loggingPrefs": {"performance": "ALL"},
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
    let session_id = session["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();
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
        std::thread::sleep(Duration::from_secs(2));

        let logs = driver_call(
            &driver,
            &client,
            Method::POST,
            &format!("/session/{}/log", session_id),
            Some(json!({"type": "performance"})),
        )?;

        if let Some(entries) = logs.as_array() {
            let mut statuses: HashMap<String, (Option<u64>, bool)> = HashMap::new();
            let mut requests: Vec<Value> = Vec::new();
            for entry in entries {
                let Some(message) = entry.get("message").and_then(|m| m.as_str()) else {
                    continue;
                };
                let Ok(perf) = serde_json::from_str::<Value>(message) else {
                    continue;
                };
                let cdp = &perf["message"];
                let params = &cdp["params"];
                let request_id = params["requestId"].as_str().unwrap_or_default().to_string();
                match cdp["method"].as_str() {
                    Some("Network.requestWillBeSent") => requests.push(json!({
                        "requestId": request_id,
                        "method": params["request"]["method"],
                        "url": params["request"]["url"],
                    })),
                    Some("Network.responseReceived") => {
                        statuses.entry(request_id).or_insert((None, false)).0 =
                            params["response"]["status"].as_u64();
                    }
                    Some("Network.loadingFailed") => {
                        statuses.entry(request_id).or_insert((None, false)).1 = true;
                    }
                    _ => {}
                }
            }
            for mut row in requests {
                let (status, failed) = statuses
                    .get(row["requestId"].as_str().unwrap_or_default())
                    .copied()
                    .unwrap_or((None, false));
                row["page"] = json!(name);
                row["status"] = json!(status);
                row["failed"] = json!(failed);
                writeln!(output_file, "{}", row)?;
            }
        }
    }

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
