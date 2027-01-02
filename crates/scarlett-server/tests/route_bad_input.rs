//! Sends bad input to every registered route of a running server.
//!
//! A route may refuse the request, or say that an integration is unported or
//! not configured (501, 502, 503). It must not answer any other 5xx, drop the
//! connection or stop answering.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rig_reqwest::reqwest;
use sqlx::{Connection as _, PgConnection};

const ROUTES: &str = include_str!("../src/api/http/route-registry-api.generated.rs");
const UUID: &str = "00000000-0000-4000-8000-000000000000";
const PARAMS: &[&str] = &[
    "x",
    "%00",
    "%ff%fe",
    UUID,
    "%27%22%3B--",
    "-1",
    "99999999999999999999",
];
const QUERIES: &[&str] = &[
    "",
    "?limit=-1&offset=-1&page=-1&perPage=-1",
    "?limit=99999999999999999999&page=9223372036854775807&perPage=9223372036854775807",
    "?limit=abc&page=abc&from=zz&to=zz&cursor=%ff",
    "?resourceId=%00&threadId=%00&agentId=%00&q=%00&projectId=%00",
];
const KEYS: &str = "name title id resourceId threadId agentId projectId factoryId provider model \
    content messages input text description url path key value metadata type runId items data \
    config limit page perPage stage branch token code state requestContext scope kind action tags";

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn routes() -> Vec<(&'static str, &'static str)> {
    let quoted = |line: &'static str, key: &str| {
        let start = line.find(key)? + key.len();
        let rest = line.get(start..)?;
        rest.get(..rest.find('"')?)
    };
    ROUTES
        .lines()
        .filter_map(|line| Some((quoted(line, "method: \"")?, quoted(line, "path: \"")?)))
        .collect()
}

fn fill(path: &str, value: &str) -> String {
    path.split('/')
        .map(|part| if part.starts_with(':') { value } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

fn bodies() -> Vec<Vec<u8>> {
    let every_key = |value: serde_json::Value| {
        let object: serde_json::Map<_, _> = KEYS
            .split_whitespace()
            .map(|key| (key.to_owned(), value.clone()))
            .collect();
        serde_json::Value::Object(object).to_string().into_bytes()
    };
    let mut bodies: Vec<Vec<u8>> = ["", "{", "null", "[]", "1", "{}"]
        .iter()
        .map(|body| body.as_bytes().to_vec())
        .collect();
    bodies.push(vec![0xff, 0xfe, 0x00]);
    bodies.push([b"[".repeat(100_000), b"]".repeat(100_000)].concat());
    bodies.extend(
        [
            serde_json::json!("a\u{0}b"),
            serde_json::Value::Null,
            serde_json::json!(-1),
            serde_json::json!(1e308),
            serde_json::json!([]),
            serde_json::json!(""),
            serde_json::json!("x"),
        ]
        .map(every_key),
    );
    bodies
}

fn cases(method: &str, path: &str, bodies: &[Vec<u8>]) -> Vec<(String, Option<Vec<u8>>)> {
    let writes = matches!(method, "POST" | "PUT" | "PATCH");
    let mut cases = Vec::new();
    for value in PARAMS {
        let target = fill(path, value);
        if writes {
            cases.push((target, Some(b"{}".to_vec())));
        } else {
            cases.extend(
                QUERIES
                    .iter()
                    .map(|query| (format!("{target}{query}"), None)),
            );
        }
    }
    if writes || method == "DELETE" {
        for value in ["x", UUID] {
            let target = fill(path, value);
            cases.extend(
                bodies
                    .iter()
                    .map(|body| (target.clone(), Some(body.clone()))),
            );
        }
    }
    cases
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn every_route_refuses_bad_input_without_failing() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref() == Ok("yes"),
        "SCARLETT_TEST_DISPOSABLE_DB must be yes"
    );
    let admin = std::env::var("SCARLETT_PG_TEST_URL")?;
    let database = format!("route_bad_input_{}", std::process::id());
    let mut connection = PgConnection::connect(&admin).await?;
    sqlx::query(&format!("CREATE DATABASE {database}"))
        .execute(&mut connection)
        .await?;
    let mut url = url::Url::parse(&admin)?;
    url.set_path(&database);

    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let home = tempfile::tempdir()?;
    let server = Server(
        Command::new(env!("CARGO_BIN_EXE_dev"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .env("DATABASE_URL", url.as_str())
            .env(
                "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            )
            .env("PORT", port.to_string())
            .env("SCARLETT_OFFLINE", "1")
            .current_dir(home.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?;
    let mut waited = 0;
    while client
        .get(format!("{base}/api/agents"))
        .send()
        .await
        .is_err()
    {
        waited += 1;
        anyhow::ensure!(waited < 600, "server did not start");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let routes = routes();
    assert!(
        routes.len() > 500,
        "route registry parsed: {}",
        routes.len()
    );
    let bodies = bodies();
    let mut failures = Vec::new();
    for (method, path) in routes {
        let methods: &[&str] = if method == "ALL" {
            &["GET", "POST"]
        } else {
            &[method]
        };
        for method in methods {
            for (target, body) in cases(method, path, &bodies) {
                let mut request = client
                    .request(method.parse()?, format!("{base}{target}"))
                    .header("accept", "application/json");
                if let Some(body) = body {
                    request = request
                        .header("content-type", "application/json")
                        .body(body);
                }
                let failure = match request.send().await {
                    Ok(response) => {
                        let status = response.status().as_u16();
                        (status >= 500 && !(501..=503).contains(&status))
                            .then(|| status.to_string())
                    }
                    Err(error) => Some(format!("no answer: {error}")),
                };
                if let Some(failure) = failure {
                    failures.push(format!("{method} {path} {failure} <- {target}"));
                    break;
                }
            }
        }
    }

    drop(server);
    sqlx::query(&format!("DROP DATABASE {database} WITH (FORCE)"))
        .execute(&mut connection)
        .await?;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
