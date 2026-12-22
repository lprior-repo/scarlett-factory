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












