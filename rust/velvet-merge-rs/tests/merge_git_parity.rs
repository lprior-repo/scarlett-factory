use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::thread;

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LANE_PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const APPROVED_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

const STUB_SOURCE: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;

fn main() {
    let mut all_args = env::args();
    let argv0 = all_args.next().unwrap_or_default();
    let tool = Path::new(&argv0)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let args: Vec<String> = all_args.collect();

    let home_raw = env::var("HOME").unwrap_or_default();
    let home = fs::canonicalize(&home_raw).unwrap_or_else(|_| PathBuf::from(&home_raw));
    let here = env::current_dir()
        .and_then(fs::canonicalize)
        .unwrap_or_default();
    let home_text = home.to_string_lossy();
    let here_text = here.to_string_lossy();
    let rel = here_text
        .strip_prefix(home_text.as_ref())
        .unwrap_or(here_text.as_ref());
    let rel = if rel.is_empty() { "/" } else { rel };

    let log_line = format!("{tool} [{rel}] {}\n", args.join(" "));
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(&home_raw).join("calls.log"))
    {
        let _ = file.write_all(log_line.as_bytes());
    }

    let scn = Path::new(&home_raw).join("scn");
    let first = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");
    let key = format!("{tool} {first} {second}");

    if key.starts_with("git ls-remote ") {
        let live = fs::read_to_string(scn.join("live_main")).unwrap_or_default();
        println!("{}\trefs/heads/main", live.trim_end_matches('\n'));
    } else if key == "git rev-parse --show-toplevel" || key.starts_with("jj root ") {
        println!("{home_raw}/src/isoloated/vb-automerge");
    } else if key == "git rev-parse --verify" {
        let revision = args.get(2).map(String::as_str).unwrap_or_default();
        let path = if revision.starts_with("refs/") { "pull_head" } else { "merge_sha" };
        print!("{}", fs::read_to_string(scn.join(path)).unwrap_or_else(|_| "cccccccccccccccccccccccccccccccccccccccc".to_owned()));
    } else if key == "git rev-parse HEAD" {
        print!("{}", fs::read_to_string(scn.join("main_head")).unwrap_or_default());
    } else if key == "git merge-base --is-ancestor" {
    } else if key == "git rev-list --parents" {
        println!("{} {} {}", fs::read_to_string(scn.join("merge_sha")).unwrap_or_else(|_| "cccccccccccccccccccccccccccccccccccccccc".to_owned()).trim(), fs::read_to_string(scn.join("live_main")).unwrap_or_default().trim(), fs::read_to_string(scn.join("pull_head")).unwrap_or_default().trim());
    } else if key == "git worktree add" {
        if let Some(target) = args.get(3) {
            let dir = Path::new(target);
            let _ = fs::create_dir_all(dir);
            let _ = fs::write(dir.join(".git"), "");
        }
    } else if key == "git merge --abort" {
    } else if key.starts_with("git merge ") {
        if scn.join("merge_fail").exists() {
            println!("Auto-merging a.txt");
            eprintln!("CONFLICT (content): Merge conflict in a.txt");
            process::exit(1);
        }
    } else if key.starts_with("git push ") {
        if scn.join("push_fail").exists() {
            eprintln!("! [rejected] HEAD -> main (fetch first)");
            process::exit(1);
        }
    } else if key.starts_with("moon ci ") {
        let counter_path = Path::new(&home_raw).join("moon_calls");
        let n = fs::read_to_string(&counter_path)
            .ok()
            .and_then(|text| text.trim().parse::<usize>().ok())
            .unwrap_or(0)
            + 1;
        let _ = fs::write(&counter_path, format!("{n}\n"));
        let exits = fs::read_to_string(scn.join("moon_exits")).unwrap_or_default();
        let code = exits
            .lines()
            .nth(n.saturating_sub(1))
            .and_then(|line| line.trim().parse::<i32>().ok())
            .unwrap_or(0);
        println!("gate stdout {n}");
        eprintln!("gate stderr {n}");
        process::exit(code);
    } else if key == "gh pr view" {
        print!("{}", fs::read_to_string(scn.join("pr.json")).unwrap_or_default());
    }
}
"#;

fn compile_stub() -> Result<PathBuf, String> {
    let pid = std::process::id();
    let src = std::env::temp_dir().join(format!("velvet-merge-stub-{pid}.rs"));
    let bin = std::env::temp_dir().join(format!("velvet-merge-stub-{pid}"));
    fs::write(&src, STUB_SOURCE).map_err(|err| format!("write stub source: {err}"))?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
    let output = Command::new(rustc)
        .args(["--edition", "2024", "-o"])
        .arg(&bin)
        .arg(&src)
        .output()
        .map_err(|err| format!("spawn rustc: {err}"))?;
    let _ = fs::remove_file(&src);
    if !output.status.success() {
        return Err(format!(
            "compile stub failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(bin)
}

fn stub_binary() -> Result<&'static Path, Box<dyn std::error::Error>> {
    static STUB_BIN: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    match STUB_BIN.get_or_init(compile_stub) {
        Ok(path) => Ok(path.as_path()),
        Err(message) => Err(message.clone().into()),
    }
}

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
    let stub = stub_binary()?;
    for tool in ["git", "gh", "jj", "moon"] {
        let path = home.join("bin").join(tool);
        if fs::hard_link(stub, &path).is_err() {
            fs::copy(stub, &path)?;
        }
    }
    let scn = home.join("scn");
    fs::write(scn.join("live_main"), text("live_main")?)?;
    fs::write(scn.join("pull_head"), text("pull_head")?)?;
    fs::write(scn.join("main_head"), text("main_head")?)?;
    fs::write(scn.join("merge_sha"), "cccccccccccccccccccccccccccccccccccccccc\n")?;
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
