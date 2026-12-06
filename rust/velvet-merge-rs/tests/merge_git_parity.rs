//! Effect parity of `velvet-merge merge --once` for the git/gh/gate paths, against output
//! recorded from the original `scripts/velvet-merge.ts` (see `tests/fixtures/git_scenarios.json`
//! for provenance). A single shell stub stands in for git, gh, jj and moon, so no real
//! repository, GitHub or gate is touched; the test compares every tool invocation (with its
//! working directory), the persisted state file, stdout and the exit status.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LANE_PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const APPROVED_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const STUB: &str = include_str!("support/toolchain-stub.sh");

fn approved_card() -> Value {
    json!({
        "id": "card-vb-1",
        "title": "[vb-1] t",
        "stages": ["review"],
        "metadata": {
            "openPullRequestNumber": 7,
            "pullRequestHeadSha": APPROVED_HEAD,
            "reviewVerdict": "approve",
            "reviewedHeadSha": APPROVED_HEAD,
            "reviewedPullRequestNumber": 7
        }
    })
}

/// Serves the approved card for the first lane project and an empty board for the second.
fn serve_factory() -> Result<String, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let items = if first.contains(LANE_PROJECT) {
                vec![approved_card()]
            } else {
                Vec::new()
            };
            let body = json!({ "workItems": items }).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut stream = reader.into_inner();
            let _ = stream.write_all(response.as_bytes());
        }
    });
    Ok(url)
}

fn write_scenario(home: &Path, setup: &Value) -> TestResult {
    let text = |key: &str| setup[key].as_str().ok_or_else(|| format!("setup.{key}"));
    for tool in ["git", "gh", "jj", "moon"] {
        let path = home.join("bin").join(tool);
        fs::write(&path, STUB)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    let scn = home.join("scn");
    fs::write(scn.join("live_main"), text("live_main")?)?;
    fs::write(scn.join("pull_head"), text("pull_head")?)?;
    fs::write(scn.join("main_head"), text("main_head")?)?;
    fs::write(scn.join("pr.json"), setup["pr"].to_string())?;
    let exits: Vec<String> = setup["moon_exits"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|code| format!("{code}\n"))
        .collect();
    fs::write(scn.join("moon_exits"), exits.concat())?;
    for flag in ["merge_fail", "push_fail"] {
        if setup[flag].as_bool() == Some(true) {
            fs::write(scn.join(flag), "")?;
        }
    }
    if setup["workspace_exists"].as_bool() == Some(true) {
        let workspace = home.join("src/isoloated/vb-automerge");
        fs::create_dir_all(&workspace)?;
        fs::write(workspace.join(".git"), "")?;
    }
    if !setup["state_seed"].is_null() {
        let state = home.join(".local/state/scarlett");
        fs::create_dir_all(&state)?;
        fs::write(
            state.join("velvet-merge.json"),
            format!("{}\n", serde_json::to_string_pretty(&setup["state_seed"])?),
        )?;
    }
    Ok(())
}

fn scratch_home(tag: &str) -> Result<PathBuf, std::io::Error> {
    let home = std::env::temp_dir().join(format!("velvet-merge-git-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    for dir in ["bin", "scn", "src/velvet-ballistics"] {
        fs::create_dir_all(home.join(dir))?;
    }
    Ok(home)
}

/// Strips the ISO timestamp the worker prefixes to a log line.
fn without_timestamp(line: &str) -> &str {
    match line.split_once(' ') {
        Some((stamp, rest))
            if stamp.len() > 20
                && stamp.ends_with('Z')
                && stamp.as_bytes().get(4) == Some(&b'-')
                && stamp.as_bytes().get(10) == Some(&b'T') =>
        {
            rest
        }
        _ => line,
    }
}

fn lines_of(text: &str, home: &str) -> Vec<String> {
    text.lines().map(|line| line.replace(home, "~")).collect()
}

/// `git rev-parse --show-toplevel` and `jj root` run concurrently in the original, so their
/// log order is a race; both orders are normalized to git first.
fn order_concurrent_pair(calls: &mut [String]) {
    for index in 0..calls.len().saturating_sub(1) {
        if calls[index].starts_with("jj ")
            && calls[index].ends_with(" root")
            && calls[index + 1].ends_with("rev-parse --show-toplevel")
        {
            calls.swap(index, index + 1);
        }
    }
}

fn check(name: &str) -> TestResult {
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/git_scenarios.json"))?;
    let scenario = &fixtures["scenarios"][name];
    let (setup, expected) = (&scenario["setup"], &scenario["expected"]);
    let home = scratch_home(name)?;
    write_scenario(&home, setup)?;
    let factory = serve_factory()?;
    let home_text = home.to_string_lossy().into_owned();

    let output = Command::new(env!("CARGO_BIN_EXE_velvet-merge"))
        .args(["merge", "--once"])
        .env("HOME", &home)
        .env("PATH", format!("{home_text}/bin:/usr/bin:/bin"))
        .env("FACTORY_URL", factory)
        .current_dir(home.join("src/velvet-ballistics"))
        .output()?;

    let mut calls = lines_of(
        &fs::read_to_string(home.join("calls.log")).unwrap_or_default(),
        &home_text,
    );
    order_concurrent_pair(&mut calls);
    let state = fs::read_to_string(home.join(".local/state/scarlett/velvet-merge.json")).ok();
    let mut stdout_text = String::new();
    BufReader::new(output.stdout.as_slice()).read_to_string(&mut stdout_text)?;
    let stdout: Vec<String> = lines_of(&stdout_text, &home_text)
        .iter()
        .map(|line| without_timestamp(line).to_owned())
        .collect();
    let _ = fs::remove_dir_all(&home);

    let strings = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(calls, strings(&expected["calls"]), "{name}: tool calls");
    assert_eq!(
        state.as_deref(),
        expected["state"].as_str(),
        "{name}: state file"
    );
    assert_eq!(stdout, strings(&expected["stdout"]), "{name}: stdout");
    assert_eq!(
        output.status.code().map(i64::from),
        expected["exit"].as_i64(),
        "{name}: exit"
    );
    Ok(())
}

#[test]
fn merges_an_approved_head_in_a_fresh_workspace_and_pushes_main() -> TestResult {
    check("merged_fresh_workspace")
}

#[test]
fn reports_and_refuses_a_head_that_conflicts_with_main() -> TestResult {
    check("conflict_refused")
}

#[test]
fn refuses_a_head_that_fails_the_gate_while_main_passes_it() -> TestResult {
    check("gate_failed_main_green_refused")
}

#[test]
fn defers_a_head_that_fails_the_gate_while_main_is_red() -> TestResult {
    check("gate_failed_main_red_deferred")
}

#[test]
fn waits_when_the_pull_request_head_moved_before_merging() -> TestResult {
    check("head_moved_waits")
}

#[test]
fn skips_a_pull_request_that_is_no_longer_open() -> TestResult {
    check("pull_request_closed_skipped")
}

#[test]
fn fails_the_pass_when_the_push_is_refused() -> TestResult {
    check("push_refused_fails_pass")
}

#[test]
fn skips_a_head_already_refused() -> TestResult {
    check("already_refused_skipped")
}

#[test]
fn skips_a_deferred_head_until_main_moves() -> TestResult {
    check("deferred_same_main_skipped")
}
