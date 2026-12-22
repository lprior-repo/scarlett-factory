#[macro_use]
extern crate serde_json;

#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

const BEAD: &str = "vb-abc1";
const CARD: &str = "card-vb-abc1";
const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const PR: &str = "https://github.com/lprior-repo/velvet-ballistics/pull/42";

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct IsolatedHome(PathBuf);

impl IsolatedHome {
    fn new() -> Result<Self, std::io::Error> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos();
        let home = std::env::temp_dir().join(format!(
            "velvet-feeder-syncrestart-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(home.join("bin"))?;
        fs::create_dir_all(home.join("src/velvet-ballistics"))?;
        fs::create_dir_all(home.join(".local/state/scarlett"))?;
        fs::write(home.join(".local/state/scarlett/velvet-feeder.json"), "{}")?;
        Ok(Self(home))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install_bd(home: &Path) -> Result<(), std::io::Error> {
    let log = home.join("bd.log");
    let push_failed = home.join("push-failed");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {log}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) echo '[]';;\n  dolt)\n    if [ \"$2\" = \"push\" ] && [ ! -f {push_failed} ]; then\n      : > {push_failed}\n      exit 1\n    fi;;\nesac\nexit 0\n",
        log = log.display(),
        push_failed = push_failed.display()
    );
    let bd = home.join("bin/bd");
    fs::write(&bd, script)?;
    fs::set_permissions(&bd, fs::Permissions::from_mode(0o755))
}

fn run_feed(home: &Path, server: &factory_fixture::FixtureServer) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env("HOME", home)
        .env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()))
        .env("FACTORY_URL", server.url())
        .current_dir(home.join("src/velvet-ballistics"))
        .output()
}

fn command_args(line: &str) -> &str {
    line.strip_prefix("--actor scarlett-factory ").unwrap_or(line)
}

#[test]
fn restart_pushes_landed_pr_settlement_without_repeating_tracker_effect() -> TestResult {
    let home = IsolatedHome::new()?;
    install_bd(home.path())?;
    let server = factory_fixture::FixtureServer::new();
    server.add_work_item(json!({
        "id": CARD,
        "title": "[vb-abc1] Add widget",
        "revision": 3,
        "stages": ["done"],
        "stageHistory": [],
        "workItem": {
            "sources": [{
                "sourceType": "pull-request",
                "url": PR,
                "metadata": {"merged": true}
            }]
        }
    }));

    let first = run_feed(home.path(), &server)?;
    assert!(first.status.success(), "first pass failed: {}", String::from_utf8_lossy(&first.stderr));
    let state_path = home.path().join(".local/state/scarlett/velvet-feeder.json");
    let after_failure: Value = serde_json::from_slice(&fs::read(&state_path)?)?;
    assert_eq!(after_failure["settled"][CARD], "closed");
    assert_eq!(after_failure["pushPending"], true);

    let first_commands: Vec<_> = fs::read_to_string(home.path().join("bd.log"))?
        .lines()
        .map(command_args)
        .map(str::to_owned)
        .collect();
    assert_eq!(first_commands.iter().filter(|line| line.as_str() == format!("close {BEAD} --reason Merged in {PR}")).count(), 1);
    assert_eq!(first_commands.iter().filter(|line| line.as_str() == "dolt push").count(), 1);
    assert_eq!(first_commands.len(), 3);
    assert!(first_commands[0].starts_with(&format!("close {BEAD} --reason Merged in ")));
    assert_eq!(first_commands[1], "ready -n 1000 --json");
    assert_eq!(first_commands[2], "dolt push");

    let restarted = run_feed(home.path(), &server)?;
    assert!(restarted.status.success(), "restart pass failed: {}", String::from_utf8_lossy(&restarted.stderr));
    let after_restart: Value = serde_json::from_slice(&fs::read(&state_path)?)?;
    assert_eq!(after_restart["settled"][CARD], "closed");
    assert_eq!(after_restart["pushPending"], false);

    let commands: Vec<_> = fs::read_to_string(home.path().join("bd.log"))?
        .lines()
        .map(command_args)
        .map(str::to_owned)
        .collect();
    assert_eq!(commands.iter().filter(|line| line.as_str() == format!("close {BEAD} --reason Merged in {PR}")).count(), 1);
    assert_eq!(commands.iter().filter(|line| line.as_str() == "dolt push").count(), 2);
    assert_eq!(commands.iter().filter(|line| line.as_str().starts_with("close ")).count(), 1);
    assert!(!commands.iter().any(|line| line.starts_with("comments ") || line.starts_with("update ")));
    assert_eq!(
        &commands[first_commands.len()..],
        &["ready -n 1000 --json".to_owned(), "dolt push".to_owned()]
    );
    Ok(())
}
