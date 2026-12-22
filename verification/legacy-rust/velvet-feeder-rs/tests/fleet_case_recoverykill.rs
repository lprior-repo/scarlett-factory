#[macro_use]
extern crate serde_json;

#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

const BEAD: &str = "vb-abc1";
const ACTOR: &str = "scarlett-factory";
const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const READY: &str = r#"[{"id":"vb-abc1","title":"Add widget","description":"Do it","priority":1,"issue_type":"task","status":"open","assignee":null,"created_at":"2026-01-01T00:00:00Z"}]"#;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct IsolatedHome(PathBuf);

impl IsolatedHome {
    fn new() -> Result<Self, std::io::Error> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_nanos();
        let home = std::env::temp_dir().join(format!(
            "velvet-feeder-recoverykill-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(home.join("bin"))?;
        fs::create_dir_all(home.join("src/velvet-ballistics"))?;
        fs::create_dir_all(home.join(".local/state/scarlett"))?;
        fs::write(
            home.join(".local/state/scarlett/velvet-feeder.json"),
            "{}",
        )?;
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
    let claimed = home.join("claimed");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {log}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready)\n    if [ -f {claimed} ]; then echo '[]'; else echo '{READY}'; fi;;\n  show)\n    if [ -f {claimed} ]; then echo '[{{\"id\":\"{BEAD}\",\"title\":\"Add widget\",\"description\":\"Do it\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"{ACTOR}\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]'; else echo '[{{\"id\":\"{BEAD}\",\"title\":\"Add widget\",\"description\":\"Do it\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"open\",\"assignee\":null,\"created_at\":\"2026-01-01T00:00:00Z\"}}]'; fi;;\n  update)\n    if [ \"$2\" = \"{BEAD}\" ] && [ \"$3\" = \"--claim\" ]; then\n      : > {claimed}.tmp && mv {claimed}.tmp {claimed}\n      kill -KILL \"$PPID\"\n    fi;;\n  dolt) exit 0;;\nesac\nexit 0\n",
        log = log.display(),
        claimed = claimed.display()
    );
    let bd = home.join("bin/bd");
    fs::write(&bd, script)?;
    use std::os::unix::fs::PermissionsExt;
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

#[test]
fn process_death_after_claim_recovers_one_card_without_stranding_the_bead() -> TestResult {
    let home = IsolatedHome::new()?;
    install_bd(home.path())?;
    let server = factory_fixture::FixtureServer::new();

    let interrupted = run_feed(home.path(), &server)?;
    assert_eq!(interrupted.status.signal(), Some(9), "feeder must die after bd claim");
    assert!(home.path().join("claimed").is_file(), "tracker claim must survive the killed feeder");
    let before_restart: Value = serde_json::from_slice(&fs::read(
        home.path().join(".local/state/scarlett/velvet-feeder.json"),
    )?)?;
    assert_eq!(before_restart["admissions"][BEAD]["phase"], "claim_pending");
    assert!(!server.requests().iter().any(|request| {
        request.method == "POST" && request.path.ends_with("/work-items")
    }));

    let resumed = run_feed(home.path(), &server)?;
    assert!(resumed.status.success(), "recovery CLI failed: {}", String::from_utf8_lossy(&resumed.stderr));
    let requests = server.requests();
    let creates: Vec<_> = requests.iter().filter(|request| {
        request.method == "POST" && request.path.ends_with("/work-items")
    }).collect();
    assert_eq!(creates.len(), 1, "recovery must create exactly one card");
    assert_eq!(creates[0].body.as_ref().map(|body| body["title"].as_str()), Some(Some("[vb-abc1] Add widget")));
    let planning_transitions: Vec<_> = requests.iter().filter(|request| {
        request.method == "POST"
            && request.path.ends_with(&format!("/work-items/card-{BEAD}/transition"))
            && request.body.as_ref().and_then(|body| body["stage"].as_str()) == Some("planning")
    }).collect();
    assert_eq!(planning_transitions.len(), 1, "recovery must acknowledge the created card in Planning");

    let calls = fs::read_to_string(home.path().join("bd.log"))?;
    assert_eq!(calls.lines().filter(|line| line.ends_with(&format!("update {BEAD} --claim"))).count(), 1);
    assert!(calls.lines().any(|line| line.ends_with(&format!("show {BEAD} --json"))));
    let final_state: Value = serde_json::from_slice(&fs::read(
        home.path().join(".local/state/scarlett/velvet-feeder.json"),
    )?)?;
    assert!(final_state.get("admissions").and_then(Value::as_object).is_none_or(|entries| !entries.contains_key(BEAD)));
    Ok(())
}
