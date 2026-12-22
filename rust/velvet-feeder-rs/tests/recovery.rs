#[macro_use]
extern crate serde_json;

#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const ACTOR: &str = "scarlett-factory";
const BEAD: &str = "vb-abc1";

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn setup(tag: &str, admissions: Value) -> Result<(PathBuf, factory_fixture::FixtureServer), Box<dyn std::error::Error>> {
    let home = std::env::temp_dir().join(format!("velvet-feeder-recovery-{}-{tag}", std::process::id()));
    fs::create_dir_all(home.join("bin"))?;
    fs::create_dir_all(home.join("src/velvet-ballistics"))?;
    fs::create_dir_all(home.join(".local/state/scarlett"))?;
    fs::write(home.join(".local/state/scarlett/velvet-feeder.json"), json!({"admissions": admissions}).to_string())?;
    let log = home.join("bd.log");
    let owner_status_lost = tag == "owner-status-lost";
    let ready = if owner_status_lost {
        json!([{
            "id": BEAD, "title": "Add widget", "description": "Do it",
            "priority": 1, "issue_type": "task", "status": "open",
            "assignee": "Lewis", "created_at": "2026-01-01T00:00:00Z"
        }]).to_string()
    } else {
        "[]".to_owned()
    };
    let shown_assignee = if owner_status_lost { "Lewis" } else { ACTOR };
    let update_exit = if owner_status_lost {
        format!("echo applied > \"{}\"; exit 1", home.join("bd-state").display())
    } else {
        "exit 0".to_owned()
    };
    let shown_status = if owner_status_lost { "dynamic" } else { "in_progress" };
    let script = format!(
        "#!/bin/sh\nset -e\necho \"$@\" >> {log}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) echo '{ready}';;\n  show) if [ \"{shown_status}\" = dynamic ]; then if [ -f \"{state}\" ]; then status=in_progress; else status=open; fi; else status={shown_status}; fi; echo '[{{\"id\":\"{BEAD}\",\"title\":\"Add widget\",\"description\":\"Do it\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"'$status'\",\"assignee\":\"{shown_assignee}\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';;\n    update) {update_exit};;
esac\nexit 0\n",
        log = log.display(),
        state = home.join("bd-state").display(),
        update_exit = update_exit
    );
    let bd = home.join("bin/bd");
    fs::write(&bd, script)?;
    fs::set_permissions(&bd, fs::Permissions::from_mode(0o755))?;
    Ok((home, factory_fixture::FixtureServer::new()))
}

fn run(home: &Path, server: &factory_fixture::FixtureServer) -> Result<(), std::io::Error> {
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env("HOME", home)
        .env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()))
        .env("FACTORY_URL", server.url())
        .current_dir(home.join("src/velvet-ballistics"))
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(String::from_utf8_lossy(&output.stderr).into_owned()));
    }
    Ok(())
}

fn admission(phase: &str) -> Value {
    json!({BEAD: {"beadId": BEAD, "projectId": PROJECT, "phase": phase}})
}

#[test]
fn recovers_existing_intake_card_without_creating_a_duplicate() -> TestResult {
    let (home, server) = setup("existing-card", admission("create_unknown"))?;
    server.add_work_item(json!({
        "id": "card-vb-abc1", "title": "[vb-abc1] Add widget", "revision": 1,
        "stages": ["intake"], "stageHistory": []
    }));
    run(&home, &server)?;
    let requests = server.requests();
    assert!(!requests.iter().any(|request| request.method == "POST" && request.path.ends_with("/work-items")));
    assert!(requests.iter().any(|request| request.method == "POST" && request.path.ends_with("/work-items/card-vb-abc1/transition")));
    let state: Value = serde_json::from_slice(&fs::read(home.join(".local/state/scarlett/velvet-feeder.json"))?)?;
    assert!(state["admissions"].get(BEAD).is_none());
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn resumes_a_durable_claim_without_stealing_or_reclaiming_it() -> TestResult {
    let (home, server) = setup("claimed-recovery", admission("claim_pending"))?;
    run(&home, &server)?;
    let requests = server.requests();
    let creates = requests.iter().filter(|request| request.method == "POST" && request.path.ends_with("/work-items")).count();
    let transitions = requests.iter().filter(|request| request.method == "POST" && request.path.ends_with("/transition")).count();
    assert_eq!(creates, 1);
    assert_eq!(transitions, 1);
    let calls = fs::read_to_string(home.join("bd.log"))?;
    assert!(!calls.lines().any(|line| line.contains("update vb-abc1 --claim")));
    let state: Value = serde_json::from_slice(&fs::read(home.join(".local/state/scarlett/velvet-feeder.json"))?)?;
    assert!(state["admissions"].get(BEAD).is_none());
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn recovers_owner_status_write_after_lost_response() -> TestResult {
    let (home, server) = setup("owner-status-lost", json!({}))?;
    run(&home, &server)?;

    let requests = server.requests();
    let creates = requests.iter().filter(|request| request.method == "POST" && request.path.ends_with("/work-items")).count();
    let transitions = requests.iter().filter(|request| request.method == "POST" && request.path.ends_with("/transition")).count();
    assert_eq!(creates, 1);
    assert_eq!(transitions, 1);

    let calls = fs::read_to_string(home.join("bd.log"))?;
    assert_eq!(calls.lines().filter(|line| line.contains("update vb-abc1 --status in_progress")).count(), 1);
    assert!(!calls.lines().any(|line| line.contains("--status open") || line.contains("--assignee \"\"")));
    let state: Value = serde_json::from_slice(&fs::read(home.join(".local/state/scarlett/velvet-feeder.json"))?)?;
    assert!(state["admissions"].get(BEAD).is_none());

    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn keeps_ambiguous_create_journaled_and_never_retries_a_missing_card() -> TestResult {
    let (home, server) = setup("ambiguous-create", admission("create_unknown"))?;
    run(&home, &server)?;
    run(&home, &server)?;
    let requests = server.requests();
    assert!(!requests.iter().any(|request| request.method == "POST" && request.path.ends_with("/work-items")));
    let state: Value = serde_json::from_slice(&fs::read(home.join(".local/state/scarlett/velvet-feeder.json"))?)?;
    assert_eq!(state["admissions"][BEAD]["phase"], "create_unknown");
    let calls = fs::read_to_string(home.join("bd.log"))?;
    assert!(!calls.lines().any(|line| line.contains("update vb-abc1 --claim")));
    fs::remove_dir_all(home)?;
    Ok(())
}
