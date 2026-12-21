#[macro_use]
extern crate serde_json;

#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READY_BEAD: &str = r#"[{"id":"vb-abc1","title":"Add widget","description":"Do it","priority":1,"issue_type":"task","status":"open","created_at":"2026-01-01T00:00:00Z"}]"#;

fn scratch_home(tag: &str) -> Result<PathBuf, std::io::Error> {
    let home =
        std::env::temp_dir().join(format!("velvet-feeder-parity-{}-{tag}", std::process::id()));
    fs::create_dir_all(home.join("bin"))?;
    fs::create_dir_all(home.join("src/velvet-ballistics"))?;
    fs::create_dir_all(home.join(".local/state/scarlett"))?;
    fs::write(home.join(".local/state/scarlett/velvet-feeder.json"), "{}")?;
    Ok(home)
}

fn write_stub_bd(home: &Path, ready: &str) -> Result<(), std::io::Error> {
    let log = home.join("bd.log");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {log}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) echo '{ready}';;\n  show) if [ \"$2\" = \"vb-abc1\" ]; then printf '[{{\"id\":\"%s\",\"title\":\"Add widget\",\"description\":\"Do it\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"scarlett-factory\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]' \"$2\"; else printf '[{{\"id\":\"%s\",\"title\":\"Fixture bead\",\"description\":\"Fixture description\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"scarlett-factory\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]' \"$2\"; fi;;\nesac\nexit 0\n",
        log = log.display()
    );
    let path = home.join("bin/bd");
    fs::write(&path, script)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
}

fn check(name: &str, ready: &str) -> TestResult {
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/feed_scenarios.json"))?;
    let expected = &fixtures["scenarios"][name];
    let home = scratch_home(name)?;
    write_stub_bd(&home, ready)?;
    let server = factory_fixture::FixtureServer::new();
    configure_scenario(&server, name)?;

    let output = run_feed_once(&home, &server)?;

    let stdout: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            line.split_once(' ')
                .map_or(line, |(_, rest)| rest)
                .to_owned()
        })
        .collect();
    let requests: Vec<String> = server
        .requests()
        .iter()
        .map(|r| {
            let body = r.body.as_ref().map_or(String::new(), Value::to_string);
            format!("{} {} {body}", r.method, r.path)
                .trim_end()
                .to_owned()
        })
        .map(|line| normalize_request_id(&line))
        .collect();
    let bd_calls: Vec<String> = fs::read_to_string(home.join("bd.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    let _ = fs::remove_dir_all(&home);

    let strings = |value: &Value| -> Vec<String> {
        value.as_array().map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
    };
    assert_eq!(
        output.status.code(),
        expected["exit"].as_i64().map(|c| c as i32),
        "{name}: exit; stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout, strings(&expected["stdout"]), "{name}: stdout");
    assert_eq!(
        requests,
        strings(&expected["requests"]),
        "{name}: Factory request sequence"
    );
    assert_eq!(bd_calls, strings(&expected["bd_calls"]), "{name}: bd calls");
    Ok(())
}

fn run_feed_once(
    home: &Path,
    server: &factory_fixture::FixtureServer,
) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env("HOME", home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .env("FACTORY_URL", server.url())
        .current_dir(home.join("src/velvet-ballistics"))
        .output()
}

fn normalize_request_id(line: &str) -> String {
    match line.split_once("\"requestId\":\"") {
        Some((head, rest)) => match rest.split_once('"') {
            Some((_, tail)) => format!("{head}\"requestId\":\"<UUID>\"{tail}"),
            None => line.to_owned(),
        },
        None => line.to_owned(),
    }
}

#[test]
fn provisions_lanes_and_dispatches_nothing_when_no_bead_is_ready() -> TestResult {
    check("no_ready_beads", "[]")
}

#[test]
fn claims_and_dispatches_one_ready_bead_to_planning() -> TestResult {
    check("one_ready_bead", READY_BEAD)
}

#[test]
fn reconciles_existing_project_with_matching_model_and_user_scope() -> TestResult {
    const PROJECT_ID: &str = "25f2524e-439f-4a78-b524-c13801228534";
    const MODEL_ID: &str = "local-5090/qwen3.8-27b-uncensored";

    let home = scratch_home("user_model_scope")?;
    write_stub_bd(&home, "[]")?;
    let server = factory_fixture::FixtureServer::new();
    server.set_primary_project_model(MODEL_ID, "user");

    let output = run_feed_once(&home, &server)?;
    let requests = server.requests();
    let _ = fs::remove_dir_all(&home);

    assert_eq!(output.status.code(), Some(0), "feeder exit");
    let path = format!("/web/factory/projects/{PROJECT_ID}");
    let mut patches = requests
        .iter()
        .filter(|r| r.method == "PATCH" && r.path == path);
    let repair = patches.next().ok_or("missing project model scope repair")?;
    assert_eq!(
        repair.body.as_ref(),
        Some(&json!({"modelScope": "factory"}))
    );
    assert!(patches.next().is_none());
    Ok(())
}

fn configure_scenario(server: &factory_fixture::FixtureServer, name: &str) -> TestResult {
    let text = match name {
        "retry" => include_str!("scenarios/retry.json"),
        "retry_refused" => include_str!("scenarios/retry_refused.json"),
        "decision_paging" => include_str!("scenarios/decision_paging.json"),
        "canceled" => include_str!("scenarios/canceled.json"),
        "merged_pr" => include_str!("scenarios/merged_pr.json"),
        _ => return Ok(()),
    };
    let config: Value = serde_json::from_str(text)?;
    for item in config["work_items"].as_array().into_iter().flatten() {
        server.add_work_item(item.clone());
    }
    if let Some(decisions) = config["decisions"].as_array() {
        server.set_decisions(decisions.clone());
    }
    server.set_retry_refusal(config["retry_refusal"].as_bool().unwrap_or(false));
    Ok(())
}

#[test]
fn retries_a_retryable_failed_decision_then_parks_the_bead() -> TestResult {
    check("retry", "[]")
}

#[test]
fn parks_the_bead_when_factory_refuses_the_retry() -> TestResult {
    check("retry_refused", "[]")
}

#[test]
fn pages_through_decisions_before_parking_each_failed_card() -> TestResult {
    check("decision_paging", "[]")
}

#[test]
fn releases_the_bead_claim_when_its_card_was_canceled() -> TestResult {
    check("canceled", "[]")
}

#[test]
fn closes_the_bead_when_its_card_pull_request_merged() -> TestResult {
    check("merged_pr", "[]")
}
