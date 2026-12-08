//! Record the original on a populated test database, then compare the Rust front door.

use std::error::Error;
use std::fs::{self, File};
use std::net::Ipv4Addr;
use std::process::Command;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::{header, redirect};
use serde_json::{json, Value};

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

/// PostgreSQL URL on the port the runner picked for this run (`SCARLETT_PARITY_PG_PORT`).
fn lab_database() -> Result<String> {
    let port = std::env::var("SCARLETT_PARITY_PG_PORT")
        .map_err(|_| "SCARLETT_PARITY_PG_PORT names the runner's PostgreSQL port")?;
    Ok(format!(
        "postgres://factory:factory@127.0.0.1:{port}/scarlett_rust_parity"
    ))
}

#[path = "../fixtures/project_storage.rs"]
mod project_storage;

const FIXTURES: &str = project_storage::SQL;
const PROJECTS: &str = "/web/factory/projects";
const PROJECT_IDS: [&str; 6] = [
    "a1000000-0000-4000-8000-000000000006",
    "a1000000-0000-4000-8000-000000000002",
    "a1000000-0000-4000-8000-000000000001",
    "a1000000-0000-4000-8000-000000000005",
    "a1000000-0000-4000-8000-000000000003",
    "a1000000-0000-4000-8000-000000000004",
];

fn load_fixtures() -> Result<()> {
    let database = lab_database()?;
    let status = Command::new("psql")
        .args([
            database.as_str(),
            "-X",
            "-q",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            FIXTURES,
        ])
        .env("PGCONNECT_TIMEOUT", "3")
        .env("PGOPTIONS", "-c statement_timeout=5000")
        .status()?;
    if !status.success() {
        return Err(format!("loading project fixtures failed: {status}").into());
    }
    Ok(())
}

fn capture(client: &Client, port: u16, path: &str, status: u16) -> Result<Value> {
    let response = client
        .get(format!("http://{}:{port}{path}", Ipv4Addr::LOCALHOST))
        .header(header::ACCEPT, "application/json")
        .send()?;
    let actual_status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let vary = response
        .headers()
        .get(header::VARY)
        .map(|value| value.to_str().map(str::to_owned))
        .transpose()?;
    let exposed = response
        .headers()
        .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .map(|value| value.to_str().map(str::to_owned))
        .transpose()?;
    let bytes = response.bytes()?;
    let body = std::str::from_utf8(&bytes)?;
    if actual_status != status || content_type.split(';').next() != Some("application/json") {
        return Err(format!(
            "GET {path}: expected {status} JSON, got {actual_status} {content_type:?}: {body}"
        )
        .into());
    }
    Ok(
        json!({"path": path, "status": actual_status, "contentType": content_type, "vary": vary, "exposed": exposed, "body": body}),
    )
}

fn body(record: &Value) -> Result<Value> {
    let text = record["body"].as_str().ok_or("missing HTTP body")?;
    Ok(serde_json::from_str(text)?)
}

fn run(port: u16) -> Result<Vec<Value>> {
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let list = capture(&client, port, PROJECTS, 200)?;
    let project_list = body(&list)?;
    let projects = project_list["projects"]
        .as_array()
        .ok_or("expected projects array")?;
    let ids = projects.iter().map(|project| project["id"].as_str());
    if !ids.eq(PROJECT_IDS.into_iter().map(Some)) {
        return Err("incorrect collection order or organization scope".into());
    }
    let legacy = &projects[2];
    let repos = legacy["repositories"]
        .as_array()
        .ok_or("expected repository links")?;
    if legacy["defaultModelPackId"] != "default"
        || repos.len() != 6
        || repos
            .iter()
            .filter(|repo| repo.get("slug") == Some(&Value::Null))
            .count()
            != 2
    {
        return Err("incorrect legacy model pack or repository hydration".into());
    }
    let mut records = vec![list];
    for (requested, project) in [
        (PROJECT_IDS[2].to_owned(), legacy),
        (PROJECT_IDS[1].to_owned(), &projects[1]),
        (PROJECT_IDS[1].to_ascii_uppercase(), &projects[1]),
    ] {
        let detail = capture(&client, port, &format!("{PROJECTS}/{requested}"), 200)?;
        let mut expected = project.clone();
        if let Some(fields) = expected.as_object_mut() {
            fields.remove("repositories");
        }
        if body(&detail)? != json!({ "project": expected }) {
            return Err(format!("GET {requested}: detail must match its stored collection fields without repository hydration").into());
        }
        records.push(detail);
    }
    for missing in [
        "a1000000-0000-4000-8000-000000000007",
        "00000000-0000-4000-8000-000000000001",
        "not-a-uuid",
        "a1000000000040008000000000000001",
        "a1000000-0000-4000-8000-000000000001%0A",
    ] {
        let record = capture(&client, port, &format!("{PROJECTS}/{missing}"), 404)?;
        if body(&record)? != json!({ "error": "Project not found" }) {
            return Err(format!("GET {missing}: incorrect not-found response").into());
        }
        records.push(record);
    }
    let features = capture(&client, port, "/web/config/features", 200)?;
    if body(&features)? != json!({ "knowledge": false, "mcp": false }) {
        return Err("unexpected optional features in the default lab".into());
    }
    records.push(features);
    let defaults = r#"{"thresholds":[14400,86400,259200]}"#;
    let uppercase = PROJECT_IDS[2].to_ascii_uppercase();
    for (id, status, expected) in [
        (
            PROJECT_IDS[2],
            200,
            r#"{"thresholds":[-1e-7,0,0.000001,120,1937657244322326.2,1e+21]}"#,
        ),
        (&uppercase, 200, defaults),
        (PROJECT_IDS[1], 200, defaults),
        (PROJECT_IDS[4], 200, defaults),
        (PROJECT_IDS[5], 200, defaults),
        (PROJECT_IDS[3], 200, defaults),
        (PROJECT_IDS[0], 200, defaults),
        (
            "a1000000-0000-4000-8000-000000000007",
            404,
            r#"{"error":"Project not found"}"#,
        ),
        ("not-a-uuid", 404, r#"{"error":"Project not found"}"#),
    ] {
        let record = capture(
            &client,
            port,
            &format!("{PROJECTS}/{id}/health/thresholds"),
            status,
        )?;
        if record["body"] != expected {
            return Err(format!(
                "GET {id} thresholds: expected {expected}, got {}",
                record["body"]
            )
            .into());
        }
        records.push(record);
    }
    records.extend(metrics(&client, port)?);
    records.extend(environments(&client, port)?);
    records.extend(intake(&client, port)?);
    records.extend(intake_rules(&client, port)?);
    Ok(records)
}

fn intake(client: &Client, port: u16) -> Result<[Value; 2]> {
    let config = capture(client, port, "/web/intake/config", 200)?;
    let bindings = capture(client, port, "/web/intake/bindings", 200)?;
    if body(&config)?
        != json!({"config": {
            "github": {"sourceIds": ["fixture-shared", "retained-choice"], "enabled": true},
            "gitlab": {"enabled": false, "sourceIds": null}
        }})
    {
        return Err(format!("incorrect registered intake selections: {}", config["body"]).into());
    }
    let bound = body(&bindings)?;
    let expected = json!({"bindings": [
        {"integrationId": "github", "sourceId": "fixture-shared", "factoryProjectId": PROJECT_IDS[2],
         "labels": null, "createdAt": "2026-01-01T00:00:00.000Z"},
        {"integrationId": "github", "sourceId": "fixture-shared", "factoryProjectId": PROJECT_IDS[1],
         "labels": [" Backend ", "P1"], "createdAt": "2026-01-01T00:00:00.000Z"},
        {"integrationId": "gitlab", "sourceId": "fixture-other-source", "factoryProjectId": PROJECT_IDS[2],
         "labels": [], "createdAt": "2026-01-01T00:00:01.123Z"}
    ]});
    if bound != expected {
        return Err(format!("incorrect visible bindings or precedence: {bound}").into());
    }
    Ok([config, bindings])
}

fn intake_rules(client: &Client, port: u16) -> Result<Vec<Value>> {
    let path = format!("{PROJECTS}/{}/intake-routes", PROJECT_IDS[2]);
    let all = capture(client, port, &path, 200)?;
    let list = body(&all)?;
    let routes = list["intakeRoutes"]
        .as_array()
        .ok_or("missing intake routes")?;
    if list["canEdit"] != true
        || !routes.iter().any(|route| {
            route["name"] == "Everything else goes to Work › Intake"
                && route["target"]["phaseKey"] == "intake"
        })
        || routes
            .windows(2)
            .any(|pair| pair[0]["position"].as_i64() >= pair[1]["position"].as_i64())
    {
        return Err(format!("incorrect stored intake rule precedence: {list}").into());
    }
    let mut records = vec![all];
    for suffix in ["?boardKey=work", "?boardKey=%77ork&boardKey=missing"] {
        let record = capture(client, port, &format!("{path}{suffix}"), 200)?;
        if body(&record)? != list {
            return Err(
                format!("incorrect Work board filter: {suffix}: {}", record["body"]).into(),
            );
        }
        records.push(record);
    }
    let empty = capture(client, port, &format!("{path}?boardKey=missing"), 200)?;
    if body(&empty)? != json!({"intakeRoutes": [], "canEdit": true}) {
        return Err("nonmatching board filter returned intake rules".into());
    }
    records.push(empty);
    let unicode_limit = format!("{path}?boardKey={}", "%F0%9F%8C%B1".repeat(128));
    let record = capture(client, port, &unicode_limit, 200)?;
    if body(&record)? != json!({"intakeRoutes": [], "canEdit": true}) {
        return Err(
            "the board key limit must count Unicode characters rather than UTF-16 units".into(),
        );
    }
    records.push(record);
    for (suffix, message) in [
        (
            String::new(),
            "boardKey: Too small: expected string to have >=1 characters",
        ),
        (
            "%F0%9F%8C%B1".repeat(129),
            "boardKey: Too big: expected string to have <=128 characters",
        ),
    ] {
        let record = capture(client, port, &format!("{path}?boardKey={suffix}"), 422)?;
        if body(&record)? != json!({"error": "invalid_request", "message": message}) {
            return Err(format!("incorrect invalid board key response: {}", record["body"]).into());
        }
        records.push(record);
    }
    let missing = capture(
        client,
        port,
        &format!("{PROJECTS}/a1000000-0000-4000-8000-000000000007/intake-routes?boardKey="),
        404,
    )?;
    if body(&missing)? != json!({"error": "Project not found"}) {
        return Err("the foreign project must be rejected before validating boardKey".into());
    }
    records.push(missing);
    Ok(records)
}

fn environments(client: &Client, port: u16) -> Result<Vec<Value>> {
    let read = |id: &str, status| {
        capture(
            client,
            port,
            &format!("{PROJECTS}/{id}/environment"),
            status,
        )
    };
    let legacy = read(PROJECT_IDS[2], 200)?;
    let legacy_body = body(&legacy)?;
    let environment = &legacy_body["environment"];
    let links = environment["repositories"]
        .as_array()
        .ok_or("environment omitted linked repositories")?;
    let summary: Vec<_> = links
        .iter()
        .map(|link| {
            json!([
                link["slug"],
                link["defaultBranch"],
                link["inEnvironment"],
                link["lastBuildStatus"],
                link["lastBuildError"]
            ])
        })
        .collect();
    if environment["sandbox"]["provider"] != "local"
        || environment["settings"] != json!({})
        || environment["sandboxWorkingDirectory"] != "/workspace/legacy"
        || environment["workspaceSetupCommand"] != "make setup"
        || summary
            != [
                json!(["acme-gl/alpha", "develop", true, "unbuilt", null]),
                json!(["acme/gamma", "main", true, "unbuilt", null]),
                json!(["acme/alpha", "main", true, "configured", null]),
                json!([null, null, false, "unbuilt", null]),
                json!([
                    "acme/beta",
                    "trunk",
                    true,
                    "failed",
                    "Synthetic build failure"
                ]),
                json!([null, null, false, "unbuilt", null]),
            ]
    {
        return Err(format!("unexpected ordered local environment: {environment}").into());
    }
    let empty = read(PROJECT_IDS[0], 200)?;
    if body(&empty)?["environment"]["repositories"] != json!([]) {
        return Err("expected an unlinked environment".into());
    }
    let unresolved = read(PROJECT_IDS[1], 200)?;
    let unresolved_body = body(&unresolved)?;
    let unresolved_links = unresolved_body["environment"]["repositories"]
        .as_array()
        .ok_or("environment omitted unresolved links")?;
    if unresolved_links.len() != 2 || unresolved_links.iter().any(|link| !link["slug"].is_null()) {
        return Err("wrong-integration and dangling repositories must not resolve".into());
    }
    let uppercase = read(&PROJECT_IDS[2].to_ascii_uppercase(), 200)?;
    if uppercase["body"] != legacy["body"] {
        return Err("uppercase UUID changed the environment".into());
    }
    let mut records = vec![legacy, empty, unresolved, uppercase];
    for missing in ["not-a-uuid", "a1000000-0000-4000-8000-000000000007"] {
        let record = read(missing, 404)?;
        if body(&record)? != json!({ "error": "Project not found" }) {
            return Err(
                format!("environment exposed unknown or out-of-org project {missing}").into(),
            );
        }
        records.push(record);
    }
    Ok(records)
}

fn metrics(client: &Client, port: u16) -> Result<Vec<Value>> {
    let project = format!("{PROJECTS}/{}/metrics", PROJECT_IDS[2]);
    let all = capture(
        client,
        port,
        &format!("{project}?from=2026-01-01&to=2026-01-03"),
        200,
    )?;
    let expected = json!({ "metrics": {
        "daysCovered": 2,
        "throughput": [{"date": "2026-01-02", "count": 2}, {"date": "2026-01-03", "count": 0}],
        "leadTime": {"medianMs": 3600000, "p90Ms": 25200000, "samples": 2},
        "wipTotal": 1,
        "sourceMix": [{"source": "manual", "count": 2}, {"source": "parity-github:issue", "count": 1}],
        "agentCoverage": [
            {"stage": "execute", "passes": 1, "byAgent": 1, "outcomes": {"done": 0, "canceled": 1, "reworked": 0, "inFlight": 0}},
            {"stage": "planning", "passes": 2, "byAgent": 2, "outcomes": {"done": 1, "canceled": 0, "reworked": 1, "inFlight": 0}}
        ]
    }});
    let got = body(&all)?;
    if got != expected {
        return Err(format!("unexpected populated overview: {got}").into());
    }
    let mut records = vec![all];
    for query in [
        "from=2026-01-01&from=2026-01-03&to=2026-01-03",
        "from=2026-01-08&to=2026-01-03",
        "from=not-a-date&to=2026-01-03",
    ] {
        let page = capture(client, port, &format!("{project}?{query}"), 200)?;
        if body(&page)? != expected {
            return Err(format!("unexpected overview for {query}").into());
        }
        records.push(page);
    }
    let exclusive = capture(
        client,
        port,
        &format!("{project}?from=2026-01-02&to=2026-01-02T14:00:00%2B01:00"),
        200,
    )?;
    let actual = &body(&exclusive)?["metrics"];
    if actual["throughput"] != json!([{"date": "2026-01-02", "count": 1}])
        || actual["leadTime"] != json!({"medianMs": 25200000, "p90Ms": 25200000, "samples": 1})
        || actual["wipTotal"] != 1
    {
        return Err(format!("incorrect exclusive upper bound or current WIP: {actual}").into());
    }
    records.push(exclusive);
    let empty = capture(
        client,
        port,
        &format!(
            "{PROJECTS}/{}/metrics?from=2021-01-01&to=2026-01-03",
            PROJECT_IDS[1]
        ),
        200,
    )?;
    let actual = &body(&empty)?["metrics"];
    if actual["daysCovered"] != 366
        || actual["throughput"][0] != json!({"date": "2025-01-03", "count": 0})
        || actual["throughput"][365] != json!({"date": "2026-01-03", "count": 0})
        || actual["leadTime"] != json!({"medianMs": null, "p90Ms": null, "samples": 0})
    {
        return Err(format!("incorrect capped empty overview: {actual}").into());
    }
    records.push(empty);
    for absent in ["a1000000-0000-4000-8000-000000000007", "not-a-uuid"] {
        let page = capture(client, port, &format!("{PROJECTS}/{absent}/metrics"), 404)?;
        if body(&page)? != json!({"error": "Project not found"}) {
            return Err(format!("incorrect missing-project overview: {absent}").into());
        }
        records.push(page);
    }
    Ok(records)
}

fn main() -> Result<()> {
    let database = lab_database()?;
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("DATABASE_URL").as_deref() != Ok(database.as_str())
    {
        return Err("project storage parity requires the isolated Scarlett database".into());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode, port, snapshot] if mode == "record" => {
            let port = port.parse()?;
            // The vendor lazily initializes intake collections before the fixture can insert.
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()?;
            capture(&client, port, "/web/intake/config", 200)?;
            load_fixtures()?;
            let records = run(port)?;
            serde_json::to_writer(File::create(snapshot)?, &records)?;
            println!("Recorded {} original responses", records.len());
        }
        [mode, port, snapshot, fallback_log] if mode == "diff" => {
            let expected: Vec<Value> = serde_json::from_reader(File::open(snapshot)?)?;
            let observed = run(port.parse()?)?;
            if expected.len() != observed.len() {
                return Err("baseline did not record the same requests".into());
            }
            for (reference, candidate) in expected.iter().zip(&observed) {
                if reference != candidate {
                    return Err(format!(
                        "response differs for {}\noriginal: {reference}\ncandidate: {candidate}",
                        candidate["path"]
                    )
                    .into());
                }
            }
            let fallbacks = fs::read_to_string(fallback_log)?;
            if !fallbacks.is_empty() {
                return Err(format!("unexpected Node fallbacks:\n{fallbacks}").into());
            }
            println!(
                "PASS: {} exact HTTP responses, no Node fallbacks",
                observed.len()
            );
        }
        _ => return Err(
            "usage: project-storage-parity record PORT SNAPSHOT | diff PORT SNAPSHOT FALLBACK_LOG"
                .into(),
        ),
    }
    Ok(())
}
