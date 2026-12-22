#[macro_use]
extern crate serde_json;

#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;

const BEAD: &str = "vb-ownerchange";
const SUCCESSOR: &str = "successor-agent";
const ACTOR: &str = "scarlett-factory";

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct ScratchHome(PathBuf);

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Deref for ScratchHome {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn scratch_home() -> Result<ScratchHome, std::io::Error> {
    let home = std::env::temp_dir().join(format!(
        "velvet-feeder-ownerchange-{}",
        std::process::id()
    ));
    fs::create_dir_all(home.join("bin"))?;
    fs::create_dir_all(home.join("src/velvet-ballistics"))?;
    fs::create_dir_all(home.join(".local/state/scarlett"))?;
    fs::write(home.join(".local/state/scarlett/velvet-feeder.json"), "{}")?;
    fs::write(home.join("assignee"), ACTOR)?;
    Ok(ScratchHome(home))
}

fn write_stub_bd(home: &Path) -> Result<(), std::io::Error> {
    let script = r#"#!/bin/sh
echo "$@" >> "$HOME/bd.log"
if [ "$1" = "--actor" ]; then shift 2; fi
case "$1" in
  show)
    printf '%s' 'successor-agent' > "$HOME/assignee"
    printf '[{"assignee":"%s"}]\n' "$(cat "$HOME/assignee")"
    ;;
  ready)
    printf '[{"id":"vb-ownerchange","title":"Successor-owned work","description":"Keep successor assignment","priority":1,"issue_type":"task","status":"open","assignee":"%s","created_at":"2026-01-01T00:00:00Z"}]\n' "$(cat "$HOME/assignee")"
    ;;
  update)
    while [ "$#" -gt 0 ]; do
      if [ "$1" = "--assignee" ] && [ "${2-}" = "" ]; then
        : > "$HOME/assignee"
      fi
      shift
    done
    ;;
esac
exit 0
"#;
    let path = home.join("bin/bd");
    fs::write(&path, script)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn run_feed_once(
    home: &Path,
    server: &factory_fixture::FixtureServer,
) -> Result<std::process::Output, std::io::Error> {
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

#[test]
fn external_successor_is_not_cleared_when_canceled_card_is_released() -> TestResult {
    let home = scratch_home()?;
    write_stub_bd(&home)?;
    let server = factory_fixture::FixtureServer::new();
    server.add_work_item(json!({
        "id": "card-vb-ownerchange",
        "title": "[vb-ownerchange] Canceled work",
        "revision": 2,
        "stages": ["canceled"],
        "stageHistory": []
    }));

    let output = run_feed_once(&home, &server)?;
    assert!(
        output.status.success(),
        "feed failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let commands = fs::read_to_string(home.join("bd.log"))?;
    assert!(commands.lines().any(|line| line == "--actor scarlett-factory show vb-ownerchange --json"));
    assert!(commands.lines().any(|line| line == "--actor scarlett-factory ready -n 1000 --json"));
    assert!(
        !commands.lines().any(|line| line.contains("update vb-ownerchange")),
        "release must not issue an update against a successor-owned bead: {commands}"
    );
    assert_eq!(fs::read_to_string(home.join("assignee"))?, SUCCESSOR);
    assert!(
        !server.requests().iter().any(|request| {
            request.method == "POST" && request.path.ends_with("/work-items")
        }),
        "successor-owned work must not be admitted as new work"
    );
    Ok(())
}
