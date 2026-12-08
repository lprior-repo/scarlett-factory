// UI native-only smoke test driver.
// Drives headless Chromium through ChromeDriver to capture which routes work
// in native-only mode. Outputs captured requests as JSONL.
//
// Usage: cargo run --bin ui-native-only-driver -- <port> <output.jsonl>
// Requires SCARLETT_PARITY_DISPOSABLE_DB=yes and DATABASE_URL set.

#![forbid(unsafe_code)]

use base64::Engine as _;
use reqwest::{blocking::Client, Method};
use serde_json::{json, Value};
use std::env;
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
    Ok(ChromeDriver {
        child,
        url: format!("http://127.0.0.1:{port}"),
    })
}

fn wait_for(url: &str, client: &Client, timeout: u64) -> Res<bool> {
    let deadline = Instant::now() + Duration::from_secs(timeout);
    loop {
        if Instant::now() > deadline {
            return Ok(false);
        }
        match client.get(url).timeout(Duration::from_secs(5)).send() {
            Ok(r) if r.status().is_success() => return Ok(true),
            _ => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn driver_call(driver: &ChromeDriver, client: &Client, method: Method, path: &str, body: Option<Value>) -> Res<Value> {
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

    // Create session
    let caps = json!({
        "alwaysMatch": [{
            "browserName": "chrome",
            "goog:chromeOptions": {
                "binary": CHROMIUM,
                "args": [
                    "--headless=new",
                    "--no-sandbox",
                    "--disable-gpu",
                    "--window-size=1280,720",
                    "--disable-dev-shm-usage",
                    "acceptInsecureCerts"
                ]
            }
        }]
    });
    let session = driver_call(&driver, &client, Method::POST, "/session", Some(caps))?;
    let session_id = session["id"].as_str().expect("session id").to_string();
    println!("ChromeDriver session: {}", session_id);

    // Enable performance logging
    driver_call(&driver, &client, Method::POST, &format!("/session/{}/log/type", session_id), Some(json!("performance")))?;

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

        // Capture performance logs
        let logs = driver_call(
            &driver,
            &client,
            Method::POST,
            &format!("/session/{}/log", session_id),
            Some(json!({"type": "performance"})),
        )?;

        if let Some(entries) = logs.as_array() {
            for entry in entries {
                if let Some(message) = entry.get("message").and_then(|m| m.as_str()) {
                    if let Ok(perf) = serde_json::from_str::<Value>(message) {
                        if let Some(network) = perf.get("network") {
                            if let Some(request_id) = network.get("requestId") {
                                let row = json!({
                                    "page": name,
                                    "requestId": request_id,
                                    "method": network.get("method"),
                                    "url": network.get("url"),
                                });
                                writeln!(output_file, "{}", row.to_string())?;
                            }
                        }
                    }
                }
            }
        }
    }

    // Delete session
    driver_call(&driver, &client, Method::DELETE, &format!("/session/{}", session_id), None)?;

    println!("Captured requests written to {}", output);
    Ok(())
}