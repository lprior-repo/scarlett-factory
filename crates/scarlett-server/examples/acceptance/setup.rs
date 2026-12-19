use super::{BRANCH, Lab};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, process::Stdio};

fn review_cmd(lab: &Lab) -> std::process::Command {
    let mut cmd = lab.bin_cmd("factory-cli");
    cmd.current_dir(lab.root.join("rust/verified-factory"))
        .env_clear();
    cmd
}

fn deterministic(lab: &Lab) -> Result<()> {
    let local = review_cmd(lab)
        .arg("--review-only")
        .stdout(Stdio::from(fs::File::create(lab.file("local.json"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("local.err"))?))
        .status()
        .context("deterministic review run")?;
    ensure!(local.success(), "deterministic review failed");
    let local: Value = lab.read_json("local.json")?;
    ensure!(
        local["approved"] == json!(true)
            && local["evidence_complete"] == json!(true)
            && local["llm_reviews"] == json!(0),
        "deterministic review incomplete"
    );
    let offline = review_cmd(lab)
        .env("FACTORY_REVIEWER_KEY", "fixture")
        .env(
            "FACTORY_REVIEWER_URL",
            "http://127.0.0.1:1/v1/chat/completions",
        )
        .args(["--review-only", "--unanimous", "--strict"])
        .stdout(Stdio::from(fs::File::create(lab.file("offline.json"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("offline.log"))?))
        .status()
        .context("offline reviewer run")?;
    ensure!(!offline.success(), "offline reviewer unexpectedly approved");
    let offline: Value = lab.read_json("offline.json")?;
    ensure!(
        offline["reviewer_required"] == json!(true)
            && offline["approved"] == json!(false)
            && offline["evidence_complete"] == json!(false)
            && offline["llm_reviews"] == json!(0),
        "offline reviewer rejection incomplete"
    );
    Ok(())
}

fn fixture(lab: &Lab) -> Result<String> {
    let mut cmd = lab.bin_cmd("parity-ops");
    cmd.args(["slice-turn-lab", "setup-sandbox"]).arg(&lab.dir);
    super::output(&mut cmd).context("sandbox setup")?;
    let src = lab.dir.join("worktree");
    let crate_dir = src.join("approved-tool-fixture");
    fs::create_dir_all(src.join(".cargo"))?;
    fs::write(
        src.join(".cargo/config.toml"),
        "[target.x86_64-unknown-linux-gnu]\nlinker = \"/usr/bin/gcc\"\n",
    )?;
    fs::create_dir_all(crate_dir.join("src"))?;
    fs::write(
        crate_dir.join("src/lib.rs"),
        "pub fn add(a:i32,b:i32)->i32 { a - b }\n",
    )?;
    fs::write(
        lab.file("protected.rs"),
        "#[test]\nfn adds_pair() { assert_eq!(approved_tool_fixture::add(3,2), 5); }\n",
    )?;
    fs::create_dir(crate_dir.join("tests")).context("fixture tests directory")?;
    fs::copy(lab.file("protected.rs"), crate_dir.join("tests/pair.rs"))?;
    let git = |args: &[&str]| {
        let mut cmd = lab.cmd("git");
        cmd.arg("-C").arg(&src).args(args);
        cmd
    };
    let mut cmd = git(&["init", "-q", "-b", "main"]);
    super::output(&mut cmd)?;
    let mut cmd = git(&["add", "."]);
    super::output(&mut cmd)?;
    let mut cmd = git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "baseline",
    ]);
    super::output(&mut cmd)?;
    let mut cmd = git(&["rev-parse", "HEAD"]);
    let pin = super::output(&mut cmd)?;
    ensure!(
        pin.len() == 40 && pin.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid baseline revision"
    );
    let mut cmd = lab.cmd("git");
    cmd.args(["clone", "-q", "--bare", "--no-local"])
        .arg(&src)
        .arg(lab.dir.join("trusted-fixture.git"));
    super::output(&mut cmd)?;
    let red = lab
        .cmd("cargo")
        .current_dir(&src)
        .args(["test", "--offline", "--locked", "--target-dir"])
        .arg(lab.file("red"))
        .stdout(Stdio::from(fs::File::create(lab.file("red.log"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("red.err"))?))
        .status()
        .context("baseline test run")?;
    ensure!(
        !red.success(),
        "baseline disagreement: the pinned fixture test unexpectedly passed"
    );
    let red = fs::read_to_string(lab.file("red.log"))?;
    ensure!(
        red.lines()
            .any(|line| line.contains("test adds_pair") && line.contains("FAILED")),
        "baseline disagreement: the expected fixture failure was not observed"
    );
    Ok(pin)
}

pub(super) fn setup(lab: &Lab) -> Result<String> {
    deterministic(lab)?;
    fixture(lab)
}

pub(super) fn green(lab: &Lab, pin: &str, tree: &str) -> Result<String> {
    let events = [
        fs::read(lab.file("events-4218")).context("missing 4218 event stream")?,
        fs::read(lab.file("events-4219")).context("missing 4219 event stream")?,
    ]
    .concat();
    fs::write(lab.file("events"), events)?;
    let mut cmd = lab.bin_cmd("parity-support");
    cmd.args(["git-remote-verify"])
        .arg(&lab.dir)
        .arg(pin)
        .arg(BRANCH)
        .arg(tree);
    super::output(&mut cmd).context("remote verification")?;
    let check = lab.file("check");
    let mut cmd = lab.cmd("git");
    cmd.args(["clone", "-q", "--no-local", "--branch", BRANCH])
        .arg(lab.dir.join("trusted-fixture.git"))
        .arg(&check);
    super::output(&mut cmd).context("fresh checkout")?;
    ensure!(
        fs::read(lab.file("protected.rs"))?
            == fs::read(check.join("approved-tool-fixture/tests/pair.rs"))?,
        "protected test changed"
    );
    let status = lab
        .cmd("cargo")
        .current_dir(&check)
        .args(["test", "--locked", "--offline", "--target-dir"])
        .arg(lab.file("green"))
        .stdout(Stdio::from(fs::File::create(lab.file("green.log"))?))
        .stderr(Stdio::from(fs::File::create(lab.file("green.err"))?))
        .status()
        .context("fresh fixture test")?;
    ensure!(status.success(), "fresh checkout test failed");
    let green = fs::read_to_string(lab.file("green.log"))?;
    ensure!(
        green
            .lines()
            .any(|line| line.contains("test adds_pair") && line.contains("ok")),
        "green test line missing"
    );
    let mut cmd = lab.cmd("git");
    cmd.args(["-C"])
        .arg(lab.dir.join("trusted-fixture.git"))
        .args(["rev-parse", BRANCH]);
    let commit = super::output(&mut cmd)?;
    ensure!(
        commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid remote commit"
    );
    Ok(commit)
}
