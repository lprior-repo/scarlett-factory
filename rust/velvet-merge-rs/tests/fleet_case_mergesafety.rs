//! Safety cases for the merge worker. Every case runs the real binary against
//! temporary local Git repositories with stub `git`, `gh`, `moon` and `jj`
//! commands; no case reaches a real remote.

use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const TARGET: &str = "offline-fixture/merge-safety";
const EXIT_CONFIG: i32 = 78;

const TOOL_SOURCE: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::process::parent_id;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio, exit};

fn root() -> PathBuf { PathBuf::from(env::var_os("FIXTURE_ROOT").expect("fixture root")) }

fn record(name: &str, line: &str) {
    let mut file = OpenOptions::new().create(true).append(true).open(root().join(name)).expect("log");
    writeln!(file, "{line}").expect("write log");
}

fn crash_worker() -> ! {
    Command::new("kill").args(["-9", &parent_id().to_string()]).status().expect("kill");
    exit(1)
}

fn delegate(args: &[String]) -> i32 {
    let output = Command::new(env::var_os("GIT_REAL").expect("real git")).args(args).stdin(Stdio::null()).output().expect("git");
    std::io::stdout().write_all(&output.stdout).expect("stdout");
    std::io::stderr().write_all(&output.stderr).expect("stderr");
    output.status.code().unwrap_or(1)
}

fn main() {
    let tool = env::args().next().and_then(|arg| Path::new(&arg).file_name().map(|name| name.to_string_lossy().into_owned())).unwrap_or_default();
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("FIXTURE_MODE").unwrap_or_default();
    let pause = root().join("pause");
    match (tool.as_str(), args.first().map(String::as_str)) {
        ("git", Some("push")) => {
            record("pushes.log", &args.join(" "));
            match mode.as_str() {
                "crash-before-push" => crash_worker(),
                "reject-push" => { eprintln!("remote rejected"); exit(1) }
                "crash-after-push" => { delegate(&args); crash_worker() }
                "land-then-fail" => { delegate(&args); exit(1) }
                "other-lands-first" => {
                    let status = Command::new(env::var_os("GIT_REAL").expect("real git"))
                        .arg("--git-dir").arg(root().join("origin.git"))
                        .args(["update-ref", "refs/heads/main", "refs/fixture/other"]).status().expect("update-ref");
                    assert!(status.success());
                    exit(delegate(&args))
                }
                _ => exit(delegate(&args)),
            }
        }
        ("git", Some("merge")) => {
            if mode == "pause-in-merge" { fs::write(&pause, "").expect("pause"); }
            exit(delegate(&args))
        }
        ("git", _) => exit(delegate(&args)),
        ("gh", Some("pr")) if args.get(1).map(String::as_str) == Some("view") => {
            print!("{}", fs::read_to_string(root().join("pr.json")).expect("pr.json"));
        }
        ("gh", _) => record("comments.log", &args.join(" ").replace('\n', " ")),
        ("moon", _) => {
            record("gates.log", &args.join(" "));
            match mode.as_str() {
                "pause-in-gate" => fs::write(&pause, "").expect("pause"),
                "crash-in-gate" => { fs::write("base.txt", "half-finished gate edit\n").expect("edit"); crash_worker() }
                "swap-board-in-gate" => { fs::rename(root().join("board-next.json"), root().join("board.json")).expect("swap"); }
                "drop-receipts-in-gate" => { fs::remove_dir_all(root().join("receipts")).expect("drop"); }
                "amend-in-gate" => {
                    let real = env::var_os("GIT_REAL").expect("real git");
                    assert!(Command::new(real).args(["commit", "--amend", "-m", "changed by the gate"]).stdout(Stdio::null()).status().expect("amend").success());
                }
                _ => {}
            }
        }
        ("jj", Some("root")) => println!("{}", env::current_dir().expect("cwd").display()),
        _ => {}
    }
}
"#;

fn stub_tool() -> TestResult<&'static Path> {
    static TOOL: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    let built = TOOL.get_or_init(|| {
        let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("merge-safety-tool-{}", std::process::id()));
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let source = directory.join("tool.rs");
        let binary = directory.join("tool");
        fs::write(&source, TOOL_SOURCE).map_err(|error| error.to_string())?;
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(compiler)
            .args(["--edition", "2024", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        Ok(binary)
    });
    built.as_deref().map_err(|error| format!("compile fixture tool: {error}").into())
}

fn command_git(cwd: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .envs([
            ("GIT_AUTHOR_NAME", "Safety Test"),
            ("GIT_AUTHOR_EMAIL", "safety@example.invalid"),
            ("GIT_COMMITTER_NAME", "Safety Test"),
            ("GIT_COMMITTER_EMAIL", "safety@example.invalid"),
        ])
        .output()?;
    if !output.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

struct Lab {
    root: PathBuf,
    head: String,
    base: String,
    factory: String,
    stop: Arc<AtomicBool>,
    env: Vec<(String, String)>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Lab {
    fn new() -> TestResult<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "scarlett-merge-safety-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root)?;
        let root = root.canonicalize()?;
        let bin = root.join("bin");
        fs::create_dir(&bin)?;
        for name in ["git", "gh", "moon", "jj"] {
            fs::copy(stub_tool()?, bin.join(name))?;
        }
        let seed = root.join("seed");
        fs::create_dir(&seed)?;
        let origin = root.join("origin.git");
        let origin = origin.to_str().ok_or("origin path is not UTF-8")?;
        command_git(&root, &["init", "--bare", "--initial-branch=main", origin])?;
        command_git(&seed, &["init", "--initial-branch=main"])?;
        fs::write(seed.join("base.txt"), "base\n")?;
        command_git(&seed, &["add", "."])?;
        command_git(&seed, &["commit", "-m", "base"])?;
        let base = command_git(&seed, &["rev-parse", "HEAD"])?;
        command_git(&seed, &["remote", "add", "origin", origin])?;
        command_git(&seed, &["push", "origin", "main"])?;
        fs::write(seed.join("other.txt"), "someone else\n")?;
        command_git(&seed, &["add", "."])?;
        command_git(&seed, &["commit", "-m", "someone else"])?;
        command_git(&seed, &["push", "origin", "HEAD:refs/fixture/other"])?;
        command_git(&seed, &["checkout", "-B", "feature", &base])?;
        fs::write(seed.join("feature.txt"), "approved\n")?;
        command_git(&seed, &["add", "."])?;
        command_git(&seed, &["commit", "-m", "approved feature"])?;
        let head = command_git(&seed, &["rev-parse", "HEAD"])?;
        command_git(&seed, &["push", "origin", "HEAD:refs/pull/7/head"])?;
        // The legacy target looks for its checkout here; configured lanes name it.
        let checkout = root.join("src/velvet-ballistics");
        fs::create_dir_all(root.join("src/isoloated"))?;
        command_git(&root, &["clone", origin, checkout.to_str().ok_or("checkout path is not UTF-8")?])?;
        fs::write(root.join("gitconfig"), "[user]\n\tname = Safety Test\n\temail = safety@example.invalid\n")?;
        let stop = Arc::new(AtomicBool::new(false));
        let factory = serve(root.clone(), Arc::clone(&stop))?;
        let lab = Self { root, head, base, factory, stop, env: Vec::new() };
        lab.approve(&lab.head, json!({}), json!({}))?;
        lab.pull_request(&lab.head)?;
        lab.configure(json!({}))?;
        Ok(lab)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn set(&mut self, name: &str, value: impl Into<String>) {
        self.env.retain(|(key, _)| key != name);
        self.env.push((name.to_owned(), value.into()));
    }

    fn unset(&mut self, name: &str) {
        self.env.retain(|(key, _)| key != name);
    }

    fn card(head: &str, metadata: Value, sessions: Value) -> TestResult<Value> {
        let mut review = json!({
            "openPullRequestNumber": 7,
            "pullRequestHeadSha": head,
            "reviewVerdict": "approve",
            "reviewedHeadSha": head,
            "reviewedPullRequestNumber": 7
        });
        let fields = review.as_object_mut().ok_or("review metadata is not an object")?;
        fields.extend(metadata.as_object().ok_or("extra metadata is not an object")?.clone());
        Ok(json!({"workItems": [{"id": "safety-card", "stages": ["pr-review"], "metadata": review, "sessions": sessions}]}))
    }

    fn approve(&self, head: &str, metadata: Value, sessions: Value) -> TestResult {
        Ok(fs::write(self.path("board.json"), Self::card(head, metadata, sessions)?.to_string())?)
    }

    fn pull_request(&self, head: &str) -> TestResult {
        let pr = json!({"state": "OPEN", "headRefOid": head, "headRefName": "feature", "baseRefName": "main"});
        Ok(fs::write(self.path("pr.json"), pr.to_string())?)
    }

    fn configure(&self, publication: Value) -> TestResult {
        let mut target = json!({"target": TARGET, "base": "main"});
        target
            .as_object_mut()
            .ok_or("publication is not an object")?
            .extend(publication.as_object().ok_or("publication options are not an object")?.clone());
        let config = json!({
            "active": true,
            "policy": {"globalCap": 4, "solLowAutoRatio": 99, "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 4096, "diskBytes": 4096}},
            "lanes": [{
                "key": "safety", "projectName": "safety", "projectId": PROJECT, "projectPrefix": "safety",
                "modelPrefix": "test", "repoId": "repo", "ownerId": "owner-id", "owner": "owner",
                "workspaceRoot": self.path("workspace"), "checkout": self.path("src/velvet-ballistics"),
                "stateFile": self.path("lane.json"), "gpuSlots": 1, "maxActive": 1, "maxParked": 1,
                "pressure": {"lowDiskBytes": 0, "lowMemoryBytes": 0, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
                "routes": [{"role": "implementer", "provider": "ai-deals", "model": "auto", "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1024, "diskBytes": 1024}}],
                "publication": target
            }]
        });
        Ok(fs::write(self.path("fleet.json"), config.to_string())?)
    }

    fn command(&self, mode: &str) -> TestResult<Command> {
        let path = std::env::var_os("PATH").ok_or("PATH is not set")?;
        let real_git = std::env::split_paths(&path)
            .map(|directory| directory.join("git"))
            .find(|candidate| candidate.is_file())
            .ok_or("git is not on PATH")?;
        let mut search = vec![self.path("bin")];
        search.extend(std::env::split_paths(&path));
        let mut command = Command::new(env!("CARGO_BIN_EXE_velvet-merge"));
        command
            .args(["merge", "--once"])
            .env("HOME", &self.root)
            .env("PATH", std::env::join_paths(search)?)
            .env("GIT_REAL", real_git)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.path("gitconfig"))
            .env("FACTORY_URL", &self.factory)
            .env("FIXTURE_ROOT", &self.root)
            .env("FIXTURE_MODE", mode)
            .env_remove("SCARLETT_FLEET_CONFIG")
            .env_remove("SCARLETT_VELVET_LEGACY_TARGET")
            .env_remove("SCARLETT_MERGE_PAUSE_FILE")
            .env_remove("SCARLETT_VERIFIED_RECEIPTS")
            .env_remove("SCARLETT_VERIFIER_PUBLIC_KEY")
            .current_dir(&self.root);
        Ok(command)
    }

    /// One pass over the configured lane.
    fn run(&self, mode: &str) -> TestResult<Run> {
        let output = self
            .command(mode)?
            .env("SCARLETT_FLEET_CONFIG", self.path("fleet.json"))
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .output()?;
        Ok(Run::from(output))
    }

    /// One pass without any fleet config.
    fn run_unconfigured(&self, mode: &str) -> TestResult<Run> {
        let output = self.command(mode)?.envs(self.env.iter().map(|(name, value)| (name, value))).output()?;
        Ok(Run::from(output))
    }

    fn count(&self, log: &str) -> usize {
        fs::read_to_string(self.path(log)).map_or(0, |text| text.lines().count())
    }

    fn origin(&self, args: &[&str]) -> TestResult<String> {
        command_git(&self.path("origin.git"), args)
    }

    fn main(&self) -> TestResult<String> {
        self.origin(&["rev-parse", "refs/heads/main"])
    }

    fn state(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&fs::read(self.path("lane.merge.json"))?)?)
    }

    /// The remote base holds exactly one merge of the approved head, on `base`.
    fn assert_merged_once_on(&self, base: &str) -> TestResult {
        let parents = self.origin(&["rev-list", "--parents", "-n", "1", "refs/heads/main"])?;
        let parents: Vec<_> = parents.split_whitespace().skip(1).collect();
        assert_eq!(parents, [base, self.head.as_str()], "the published merge must join the base and the approved head");
        assert_eq!(self.origin(&["rev-list", "--count", "--merges", "refs/heads/main"])?, "1", "the head must be merged once");
        Ok(())
    }

    fn assert_recorded_once(&self) -> TestResult {
        let state = self.state()?;
        assert!(state["pending"].is_null(), "a settled merge leaves nothing pending: {state}");
        let receipts = state["verified_merges"].as_object().ok_or("no verified merge was recorded")?;
        assert_eq!(receipts.keys().collect::<Vec<_>>(), [&self.main()?], "the landed merge is recorded once");
        Ok(())
    }

    fn assert_untouched(&self, run: &Run) -> TestResult {
        assert_eq!(self.main()?, self.base, "the remote base must not move: {run:?}");
        assert_eq!(self.count("pushes.log"), 0, "no push may be attempted: {run:?}");
        assert_eq!(self.count("comments.log"), 0, "no verdict may be written: {run:?}");
        Ok(())
    }
}

#[derive(Debug)]
struct Run {
    code: Option<i32>,
    stdout: String,
    _stderr: String,
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            _stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

fn serve(root: PathBuf, stop: Arc<AtomicBool>) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            let mut line = String::new();
            while matches!(reader.read_line(&mut line), Ok(count) if count > 0) && line != "\r\n" {
                line.clear();
            }
            if let Ok(mut log) = fs::OpenOptions::new().create(true).append(true).open(root.join("factory.log")) {
                let _ = writeln!(log, "{}", request.trim());
            }
            let body = if request.contains("GET /web/factory/projects ") {
                json!({"projects": [{"id": PROJECT, "name": "safety"}]}).to_string()
            } else if request.contains(PROJECT) {
                fs::read_to_string(root.join("board.json")).unwrap_or_default()
            } else {
                json!({"workItems": []}).to_string()
            };
            let _ = write!(
                reader.into_inner(),
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(format!("http://{address}"))
}

// 1. The hardcoded target needs an explicit opt-in.

#[test]
fn missing_fleet_config_refuses_to_start_without_the_exact_opt_in() -> TestResult {
    let mut lab = Lab::new()?;
    for value in [None, Some(""), Some("0"), Some("true")] {
        if let Some(value) = value {
            lab.set("SCARLETT_VELVET_LEGACY_TARGET", value);
        }
        let run = lab.run_unconfigured("")?;
        assert_eq!(run.code, Some(EXIT_CONFIG), "{value:?}: {run:?}");
        assert!(run.stdout.contains("SCARLETT_FLEET_CONFIG") && run.stdout.contains("SCARLETT_VELVET_LEGACY_TARGET=1"), "{run:?}");
        assert_eq!(lab.count("factory.log"), 0, "a refused start must not read approvals");
        lab.assert_untouched(&run)?;
    }
    Ok(())
}

#[test]
fn explicit_opt_in_still_merges_the_legacy_target() -> TestResult {
    let mut lab = Lab::new()?;
    lab.set("SCARLETT_VELVET_LEGACY_TARGET", "1");
    let run = lab.run_unconfigured("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.base)
}

#[test]
fn service_unit_does_not_restart_on_a_configuration_error() {
    let unit = include_str!("../../../deploy/systemd/scarlett-native-velvet-merge.service");
    assert!(unit.lines().any(|line| line == format!("RestartPreventExitStatus={EXIT_CONFIG}")));
}

// 2. The pause file stops merges, pushes and verdicts.

#[test]
fn pause_file_stops_the_pass_until_it_is_removed() -> TestResult {
    let mut lab = Lab::new()?;
    lab.set("SCARLETT_MERGE_PAUSE_FILE", lab.path("pause").display().to_string());
    fs::write(lab.path("pause"), "")?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.stdout.contains("merging is paused"), "{run:?}");
    assert_eq!(lab.count("gates.log") + lab.count("factory.log"), 0, "a paused pass does no work");
    lab.assert_untouched(&run)?;
    fs::remove_file(lab.path("pause"))?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.base)
}

#[test]
fn pause_created_during_the_gate_stops_the_push() -> TestResult {
    let mut lab = Lab::new()?;
    lab.set("SCARLETT_MERGE_PAUSE_FILE", lab.path("pause").display().to_string());
    let run = lab.run("pause-in-gate")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.count("gates.log"), 1);
    assert!(run.stdout.contains("merging is paused"), "{run:?}");
    lab.assert_untouched(&run)?;
    assert!(lab.state()?["pending"].is_null(), "a paused merge restarts from scratch");
    fs::remove_file(lab.path("pause"))?;
    lab.run("")?;
    lab.assert_merged_once_on(&lab.base)?;
    lab.assert_recorded_once()
}

#[test]
fn pause_created_during_the_gate_stops_the_legacy_push() -> TestResult {
    let mut lab = Lab::new()?;
    lab.set("SCARLETT_VELVET_LEGACY_TARGET", "1");
    lab.set("SCARLETT_MERGE_PAUSE_FILE", lab.path("pause").display().to_string());
    let run = lab.run_unconfigured("pause-in-gate")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.count("gates.log"), 1, "{run:?}");
    lab.assert_untouched(&run)
}

#[test]
fn pause_holds_back_the_conflict_verdict() -> TestResult {
    let mut lab = Lab::new()?;
    lab.set("SCARLETT_MERGE_PAUSE_FILE", lab.path("pause").display().to_string());
    let seed = lab.path("seed");
    command_git(&seed, &["checkout", "-B", "conflicting", &lab.base])?;
    fs::write(seed.join("feature.txt"), "conflicting\n")?;
    command_git(&seed, &["add", "."])?;
    command_git(&seed, &["commit", "-m", "conflicting base"])?;
    command_git(&seed, &["push", "origin", "HEAD:main"])?;
    let run = lab.run("pause-in-merge")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.count("comments.log"), 0, "a paused worker must not publish its verdict: {run:?}");
    fs::remove_file(lab.path("pause"))?;
    lab.run("")?;
    assert_eq!(lab.count("comments.log"), 1, "the verdict is published after the pause");
    Ok(())
}

#[test]
fn unreadable_pause_file_counts_as_paused() -> TestResult {
    let mut lab = Lab::new()?;
    fs::write(lab.path("not-a-directory"), "")?;
    lab.set("SCARLETT_MERGE_PAUSE_FILE", lab.path("not-a-directory/pause").display().to_string());
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.stdout.contains("merging is paused"), "{run:?}");
    lab.assert_untouched(&run)
}

#[test]
fn relative_or_empty_pause_path_is_a_configuration_error() -> TestResult {
    let mut lab = Lab::new()?;
    for path in ["", "pause"] {
        lab.set("SCARLETT_MERGE_PAUSE_FILE", path);
        let run = lab.run("")?;
        assert_eq!(run.code, Some(EXIT_CONFIG), "{path:?}: {run:?}");
        assert!(run.stdout.contains("SCARLETT_MERGE_PAUSE_FILE"), "{run:?}");
        lab.assert_untouched(&run)?;
    }
    Ok(())
}

// 3. A builder cannot approve its own change.

fn build_session() -> Value {
    json!({"work": {"sessionId": "builder-session", "threadId": "builder-thread", "branch": "feature"}})
}

#[test]
fn approval_by_the_authoring_session_is_refused() -> TestResult {
    let mut lab = Lab::new()?;
    for reviewer in [
        json!({"reviewerSessionId": "builder-session"}),
        json!({"reviewerSessionId": "reviewer-session", "reviewerThreadId": "builder-thread"}),
    ] {
        lab.approve(&lab.head, reviewer, build_session())?;
        let run = lab.run("")?;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stdout.contains("recorded by a session that worked on the change"), "{run:?}");
        assert_eq!(lab.count("gates.log"), 0);
        lab.assert_untouched(&run)?;
        lab.set("SCARLETT_VELVET_LEGACY_TARGET", "1");
        let run = lab.run_unconfigured("")?;
        assert!(run.stdout.contains("recorded by a session that worked on the change"), "{run:?}");
        lab.assert_untouched(&run)?;
        lab.unset("SCARLETT_VELVET_LEGACY_TARGET");
    }
    Ok(())
}

#[test]
fn approval_that_becomes_self_approval_during_the_gate_is_not_pushed() -> TestResult {
    let lab = Lab::new()?;
    lab.approve(&lab.head, json!({"reviewerSessionId": "reviewer-session"}), build_session())?;
    let next = Lab::card(&lab.head, json!({"reviewerSessionId": "builder-session"}), build_session())?;
    fs::write(lab.path("board-next.json"), next.to_string())?;
    let run = lab.run("swap-board-in-gate")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.count("gates.log"), 1);
    lab.assert_untouched(&run)
}

#[test]
fn missing_identity_defers_when_required_and_warns_otherwise() -> TestResult {
    let lab = Lab::new()?;
    lab.configure(json!({"requireReviewerIdentity": true}))?;
    for (reviewer, sessions) in [
        (json!({}), build_session()),
        (json!({"reviewerSessionId": "  "}), build_session()),
        (json!({"reviewerSessionId": 5}), build_session()),
        (json!({"reviewerSessionId": "reviewer-session"}), json!({})),
        (json!({"reviewerSessionId": "reviewer-session"}), json!({"review": {"sessionId": "reviewer-session"}})),
    ] {
        lab.approve(&lab.head, reviewer, sessions)?;
        let run = lab.run("")?;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stdout.contains("deferred") && run.stdout.contains("requireReviewerIdentity"), "{run:?}");
        assert_eq!(lab.count("gates.log"), 0);
        lab.assert_untouched(&run)?;
    }
    lab.configure(json!({}))?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.stdout.contains("warning"), "{run:?}");
    lab.assert_merged_once_on(&lab.base)
}

#[test]
fn independent_reviewer_satisfies_the_identity_requirement() -> TestResult {
    let lab = Lab::new()?;
    lab.configure(json!({"requireReviewerIdentity": true}))?;
    let mut sessions = build_session();
    sessions["review"] = json!({"sessionId": "reviewer-session", "threadId": "reviewer-thread"});
    lab.approve(&lab.head, json!({"reviewerSessionId": "reviewer-session", "reviewerThreadId": "reviewer-thread"}), sessions)?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(!run.stdout.contains("warning"), "{run:?}");
    lab.assert_merged_once_on(&lab.base)
}

// 4. A target can require a receipt signed by the independent verifier.

fn key(seed: u8) -> TestResult<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).map_err(|error| error.to_string().into())
}

impl Lab {
    fn require_receipts(&mut self) -> TestResult {
        self.configure(json!({"requireSignedReceipt": true}))?;
        fs::create_dir_all(self.path("receipts"))?;
        fs::write(self.path("verifier.pub"), key(7)?.public_key().as_ref())?;
        self.set("SCARLETT_VERIFIED_RECEIPTS", self.path("receipts").display().to_string());
        self.set("SCARLETT_VERIFIER_PUBLIC_KEY", self.path("verifier.pub").display().to_string());
        Ok(())
    }

    fn tree(&self) -> TestResult<String> {
        self.origin(&["rev-parse", &format!("{}^{{tree}}", self.head)])
    }

    /// The document `scarlett-verify` signs, long past its publishing expiry.
    fn receipt(&self) -> TestResult<Value> {
        Ok(json!({
            "policy": "scarlett-cargo-v1", "task_id": "task", "generation": 1, "worker_id": "worker",
            "author_id": "worker", "reviewer_id": "ed25519:verifier", "tree": self.tree()?, "base": self.base,
            "branch": "feature", "repository": format!("https://github.com/{TARGET}.git"), "package": "fixture",
            "passed": 2, "failed": 0, "ignored": 0, "approved": true, "toolchain": "rustc fixture",
            "expires": 1, "artifact_id": "artifact"
        }))
    }

    fn install_receipt(&self, receipt: &Value, seed: u8) -> TestResult {
        let bytes = serde_json::to_vec(receipt)?;
        fs::write(self.path("receipts").join(format!("{}.sig", self.tree()?)), key(seed)?.sign(&bytes).as_ref())?;
        Ok(fs::write(self.path("receipts").join(format!("{}.json", self.tree()?)), bytes)?)
    }
}

#[test]
fn expired_but_valid_receipt_authorizes_the_merge() -> TestResult {
    for repository in [format!("https://github.com/{TARGET}.git"), format!("https://github.com/{TARGET}"), String::new()] {
        let mut lab = Lab::new()?;
        lab.require_receipts()?;
        let mut receipt = lab.receipt()?;
        // An empty case stands for the exact configured remote URL.
        receipt["repository"] = if repository.is_empty() { json!(lab.path("origin.git")) } else { json!(repository) };
        lab.install_receipt(&receipt, 7)?;
        let run = lab.run("")?;
        assert_eq!(run.code, Some(0), "{run:?}");
        lab.assert_merged_once_on(&lab.base)?;
    }
    Ok(())
}

#[test]
fn missing_or_invalid_receipt_defers_the_merge() -> TestResult {
    let mut lab = Lab::new()?;
    lab.require_receipts()?;
    let deferred = |case: &str| -> TestResult {
        let run = lab.run("")?;
        assert_eq!(run.code, Some(0), "{case}: {run:?}");
        assert!(run.stdout.contains("deferred") && run.stdout.contains("receipt"), "{case}: {run:?}");
        assert_eq!(lab.count("gates.log"), 0, "{case}");
        lab.assert_untouched(&run)
    };
    deferred("missing")?;
    lab.install_receipt(&lab.receipt()?, 8)?;
    deferred("signed by another key")?;
    for (field, value) in [
        ("approved", json!(false)),
        ("approved", json!(null)),
        ("tree", json!(lab.origin(&["rev-parse", "main^{tree}"])?)),
        ("branch", json!("another-branch")),
        ("repository", json!("https://github.com/offline-fixture/another.git")),
        ("repository", json!(format!("https://elsewhere.invalid/{TARGET}.git"))),
        ("policy", json!("another-policy")),
        ("reviewer_id", json!("worker")),
        ("author_id", json!("someone-else")),
        ("base", json!(lab.origin(&["rev-parse", "refs/fixture/other"])?)),
        ("base", json!("--help")),
        ("generation", json!(0)),
        ("passed", json!(0)),
        ("failed", json!(1)),
        ("ignored", json!(1)),
        ("toolchain", json!(" ")),
        ("artifact_id", json!(null)),
        ("required_tests", json!([])),
        ("unknown_field", json!(true)),
    ] {
        let mut receipt = lab.receipt()?;
        receipt[field] = value;
        lab.install_receipt(&receipt, 7)?;
        deferred(&format!("{field}={}", receipt[field]))?;
    }
    lab.install_receipt(&lab.receipt()?, 7)?;
    fs::remove_file(lab.path("receipts").join(format!("{}.sig", lab.tree()?)))?;
    deferred("unsigned")
}

#[test]
fn receipt_withdrawn_during_the_gate_stops_the_push() -> TestResult {
    let mut lab = Lab::new()?;
    lab.require_receipts()?;
    lab.install_receipt(&lab.receipt()?, 7)?;
    let run = lab.run("drop-receipts-in-gate")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.count("gates.log"), 1);
    lab.assert_untouched(&run)
}

#[test]
fn required_receipts_without_a_usable_verifier_are_a_configuration_error() -> TestResult {
    let mut lab = Lab::new()?;
    lab.require_receipts()?;
    let refused = |lab: &Lab, name: &str| -> TestResult {
        let run = lab.run("")?;
        assert_eq!(run.code, Some(EXIT_CONFIG), "{name}: {run:?}");
        assert!(run.stdout.contains(name), "{name}: {run:?}");
        lab.assert_untouched(&run)
    };
    for name in ["SCARLETT_VERIFIED_RECEIPTS", "SCARLETT_VERIFIER_PUBLIC_KEY"] {
        lab.unset(name);
        refused(&lab, name)?;
        lab.set(name, "relative");
        refused(&lab, name)?;
        lab.require_receipts()?;
    }
    fs::write(lab.path("verifier.pub"), "short")?;
    refused(&lab, "SCARLETT_VERIFIER_PUBLIC_KEY")?;
    lab.require_receipts()?;
    // A key or receipt that the builder's own checkout can supply proves nothing.
    let planted = lab.path("src/velvet-ballistics/verifier.pub");
    fs::copy(lab.path("verifier.pub"), &planted)?;
    lab.set("SCARLETT_VERIFIER_PUBLIC_KEY", planted.display().to_string());
    refused(&lab, "SCARLETT_VERIFIER_PUBLIC_KEY")
}

// 5. Recovery converges from every crash point.

#[test]
fn crash_after_saving_the_merge_and_before_the_push_is_re_evaluated() -> TestResult {
    let lab = Lab::new()?;
    let run = lab.run("crash-before-push")?;
    assert_eq!(run.code, None, "the worker must have been killed: {run:?}");
    assert_eq!(lab.main()?, lab.base);
    assert!(lab.state()?["pending"]["merge_sha"].as_str().is_some_and(|sha| sha.len() == 40), "the crash follows the durable merge SHA");
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.base)?;
    lab.assert_recorded_once()
}

#[test]
fn crash_after_the_push_records_the_landed_merge_once() -> TestResult {
    let lab = Lab::new()?;
    assert_eq!(lab.run("crash-after-push")?.code, None);
    let landed = lab.main()?;
    // Someone else has already built on the landed merge.
    command_git(&lab.path("seed"), &["fetch", "origin", "main"])?;
    command_git(&lab.path("seed"), &["checkout", "--detach", "FETCH_HEAD"])?;
    command_git(&lab.path("seed"), &["commit", "--allow-empty", "-m", "later work"])?;
    command_git(&lab.path("seed"), &["push", "origin", "HEAD:main"])?;
    let later = lab.main()?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    let state = lab.state()?;
    assert!(state["pending"].is_null(), "{state}");
    assert_eq!(state["verified_merges"].as_object().ok_or("merge was not recorded")?.keys().collect::<Vec<_>>(), [&landed]);
    // GitHub can still report the pull request as open for a while.
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.main()?, later, "a landed head is never merged again");
    assert_eq!(lab.count("pushes.log"), 1);
    assert_eq!(lab.count("gates.log"), 1);
    assert_eq!(lab.state()?["verified_merges"], state["verified_merges"]);
    Ok(())
}

#[test]
fn crash_inside_the_gate_is_re_evaluated_from_a_clean_workspace() -> TestResult {
    let lab = Lab::new()?;
    assert_eq!(lab.run("crash-in-gate")?.code, None);
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.base)?;
    assert_eq!(lab.origin(&["show", "main:base.txt"])?, "base");
    lab.assert_recorded_once()
}

#[test]
fn push_reported_as_failed_but_landed_is_recorded() -> TestResult {
    let lab = Lab::new()?;
    let run = lab.run("land-then-fail")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.base)?;
    lab.assert_recorded_once()
}

#[test]
fn rejected_pushes_are_bounded_and_retried_once_the_base_moves() -> TestResult {
    let lab = Lab::new()?;
    for attempt in 1..=3 {
        let run = lab.run("reject-push")?;
        assert_eq!(run.code, Some(1), "attempt {attempt} must report the failed push: {run:?}");
        assert_eq!(lab.count("gates.log"), attempt);
    }
    for _ in 0..2 {
        let run = lab.run("reject-push")?;
        assert_eq!(run.code, Some(0), "an exhausted merge must not fail every tick: {run:?}");
        assert_eq!(lab.count("gates.log"), 3, "an exhausted merge must not run the gate again");
        assert_eq!(lab.count("pushes.log"), 3);
        assert!(lab.state()?["pending"].is_null());
    }
    assert_eq!(lab.main()?, lab.base);
    lab.origin(&["update-ref", "refs/heads/main", "refs/fixture/other"])?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.origin(&["rev-parse", "refs/fixture/other"])?)?;
    lab.assert_recorded_once()
}

#[test]
fn push_never_overwrites_a_commit_that_landed_first() -> TestResult {
    let lab = Lab::new()?;
    let other = lab.origin(&["rev-parse", "refs/fixture/other"])?;
    let run = lab.run("other-lands-first")?;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert_eq!(lab.main()?, other, "someone else's commit must survive");
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&other)?;
    lab.assert_recorded_once()
}

#[test]
fn stale_pending_merge_does_not_block_a_newly_approved_head() -> TestResult {
    let mut lab = Lab::new()?;
    let run = lab.run("amend-in-gate")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(lab.state()?["pending"]["stale"], true);
    let seed = lab.path("seed");
    fs::write(seed.join("feature.txt"), "approved again\n")?;
    command_git(&seed, &["commit", "-am", "new approved head"])?;
    lab.head = command_git(&seed, &["rev-parse", "HEAD"])?;
    command_git(&seed, &["push", "origin", "HEAD:refs/pull/7/head"])?;
    lab.approve(&lab.head, json!({}), json!({}))?;
    lab.pull_request(&lab.head)?;
    let run = lab.run("")?;
    assert_eq!(run.code, Some(0), "{run:?}");
    lab.assert_merged_once_on(&lab.base)?;
    lab.assert_recorded_once()
}

#[test]
fn unchanged_stale_merge_is_retried_a_bounded_number_of_times() -> TestResult {
    let lab = Lab::new()?;
    for _ in 0..5 {
        let run = lab.run("amend-in-gate")?;
        assert_eq!(run.code, Some(0), "{run:?}");
    }
    assert_eq!(lab.count("gates.log"), 3);
    assert_eq!(lab.count("pushes.log"), 0);
    assert_eq!(lab.main()?, lab.base);
    Ok(())
}
