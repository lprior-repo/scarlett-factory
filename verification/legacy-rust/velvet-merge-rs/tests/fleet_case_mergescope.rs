use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PUBLISHED_PROJECT: &str = "d839a681-ae4a-451f-8c94-c145e11b12ab";
const OTHER_PROJECT: &str = "0eb40dc4-d65e-4648-af36-95082f0d7266";
const TARGET: &str = "offline-fixture/merge-scope";
const PR_NUMBER: u64 = 7;

const TOOL_SOURCE: &str = r#"
use std::env;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn main() {
    let Some(name) = env::args().next().and_then(|arg| {
        Path::new(&arg).file_name().map(|value| value.to_string_lossy().into_owned())
    }) else {
        std::process::exit(2);
    };
    let args: Vec<String> = env::args().skip(1).collect();
    match name.as_str() {
        "git" => {
            let Ok(git_real) = env::var("GIT_REAL") else { std::process::exit(2) };
            let output = Command::new(&git_real)
                .args(&args)
                .stdin(Stdio::null())
                .output();
            match output {
                Ok(output) => {
                    let _ = std::io::stdout().write_all(&output.stdout);
                    let _ = std::io::stderr().write_all(&output.stderr);
                    if !output.status.success() {
                        eprintln!("fixture git failed: GIT_REAL={git_real} args={args:?} cwd={:?} status={}", env::current_dir(), output.status);
                    }
                    std::process::exit(output.status.code().map_or(1, |code| code));
                }
                Err(error) => {
                    eprintln!("fixture git delegation failed (GIT_REAL={git_real}): {error}");
                    std::process::exit(1);
                }
            }
        }
        "gh" => {
            match env::var("SCARLETT_TEST_PR_JSON") {
                Ok(value) => print!("{value}"),
                Err(_) => std::process::exit(2),
            }
        }
        "moon" => {}
        "jj" => {
            if args.first().map(String::as_str) == Some("root") {
                match env::current_dir() {
                    Ok(path) => println!("{}", path.display()),
                    Err(_) => std::process::exit(2),
                }
            }
        }
        _ => std::process::exit(2),
    }
}
"#;

struct TempTree(PathBuf);

impl TempTree {
    fn new() -> TestResult<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "scarlett-merge-scope-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Factory {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Factory {
    fn start(project_with_approval: Option<&'static str>, head: String) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_requests = Arc::clone(&requests);
        let thread_stop = Arc::clone(&stop);
        let server = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let mut reader = BufReader::new(stream);
                        let mut first_line = String::new();
                        if reader.read_line(&mut first_line).is_err() {
                            continue;
                        }
                        let path = first_line.split_whitespace().nth(1).unwrap_or_default().to_owned();
                        loop {
                            let mut line = String::new();
                            if !matches!(reader.read_line(&mut line), Ok(count) if count > 0 && line != "\r\n") {
                                break;
                            }
                        }
                        if let Ok(mut captured) = thread_requests.lock() {
                            captured.push(path.clone());
                        }
                        let response_body = if path == "/web/factory/projects" {
                            json!({"projects": [
                                {"id": PUBLISHED_PROJECT, "name": "Merge scope published-lane"},
                                {"id": OTHER_PROJECT, "name": "Merge scope other-lane"}
                            ]}).to_string()
                        } else {
                            let has_approval = project_with_approval.is_some_and(|project| path.contains(project));
                            let items = if has_approval {
                                vec![json!({
                                    "id": "merge-scope-approval",
                                    "title": "merge-scope acceptance card",
                                    "stages": ["review"],
                                    "metadata": {
                                        "openPullRequestNumber": PR_NUMBER,
                                        "pullRequestHeadSha": head.clone(),
                                        "reviewVerdict": "approve",
                                        "reviewedHeadSha": head.clone(),
                                        "reviewedPullRequestNumber": PR_NUMBER
                                    }
                                })]
                            } else {
                                Vec::new()
                            };
                            json!({"workItems": items}).to_string()
                        };
                        let response = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response_body}",
                            response_body.len()
                        );
                        let mut stream = reader.into_inner();
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            url: format!("http://{address}"),
            requests,
            stop,
            thread: Some(server),
        })
    }

    fn requests(&self) -> TestResult<Vec<String>> {
        self.requests.lock().map(|requests| requests.clone()).map_err(|_| "Factory request log poisoned".into())
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(program: &str, args: &[&str], cwd: &Path) -> TestResult<Output> {
    Ok(Command::new(program).args(args).current_dir(cwd).output()?)
}

fn git(cwd: &Path, args: &[&str]) -> TestResult<String> {
    let output = run("git", args, cwd)?;
    if !output.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn compile_tools(root: &Path) -> TestResult<PathBuf> {
    let source = root.join("fixture-tools.rs");
    let binary = root.join("fixture-tool");
    fs::write(&source, TOOL_SOURCE)?;
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(compiler).args(["--edition", "2024", "-o"]).arg(&binary).arg(&source).output()?;
    if !output.status.success() {
        return Err(format!("compile fixture tools failed: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    for name in ["git", "gh", "moon", "jj"] {
        fs::hard_link(&binary, bin.join(name))?;
    }
    Ok(bin)
}

fn repository(root: &Path) -> TestResult<(PathBuf, PathBuf, String)> {
    let bare = root.join("origin.git");
    let seed = root.join("seed");
    let checkout = root.join("checkout");
    fs::create_dir(&seed)?;
    let bare_path = bare.to_str().ok_or("bare remote path is not UTF-8")?;
    let checkout_path = checkout.to_str().ok_or("checkout path is not UTF-8")?;
    let output = Command::new("git").args(["init", "--bare", "--initial-branch=main"]).arg(&bare).output()?;
    if !output.status.success() {
        return Err(format!("initialize bare remote: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    git(&seed, &["init", "--initial-branch=main"])?;
    git(&seed, &["config", "user.name", "Merge Scope Test"])?;
    git(&seed, &["config", "user.email", "merge-scope@example.invalid"])?;
    fs::write(seed.join("base.txt"), "base\n")?;
    git(&seed, &["add", "base.txt"])?;
    git(&seed, &["commit", "-m", "base"])?;
    git(&seed, &["remote", "add", "origin", bare_path])?;
    git(&seed, &["push", "origin", "main"])?;
    git(&seed, &["checkout", "-b", "feature"])?;
    fs::write(seed.join("feature.txt"), "approved\n")?;
    git(&seed, &["add", "feature.txt"])?;
    git(&seed, &["commit", "-m", "approved feature"])?;
    let head = git(&seed, &["rev-parse", "HEAD"])?;
    git(&seed, &["push", "origin", "HEAD:refs/pull/7/head"])?;
    git(&seed, &["checkout", "main"])?;
    let output = Command::new("git").args(["clone", bare_path, checkout_path]).output()?;
    if !output.status.success() {
        return Err(format!("clone local remote: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    git(&checkout, &["config", "user.name", "Merge Scope Test"])?;
    git(&checkout, &["config", "user.email", "merge-scope@example.invalid"])?;
    Ok((checkout, bare, head))
}

fn policy() -> Value {
    json!({
        "globalCap": 4,
        "solLowAutoRatio": 99,
        "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 4096, "diskBytes": 4096}
    })
}

fn lane(root: &Path, key: &str, project: &str, checkout: &Path, state: &Path, publication: Option<Value>) -> Value {
    let mut lane = json!({
        "key": key,
        "projectId": project,
        "projectName": format!("Merge scope {key}"),
        "projectPrefix": "merge-scope",
        "modelPrefix": "test-model",
        "repoId": format!("repo-{key}"),
        "ownerId": format!("owner-{key}"),
        "owner": "acceptance",
        "workspaceRoot": root.join(format!("workspace-{key}")),
        "checkout": checkout,
        "stateFile": state,
        "gpuSlots": 1,
        "maxActive": 1,
        "maxParked": 1,
        "pressure": {"lowDiskBytes": 0, "lowMemoryBytes": 0, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
        "routes": [{"role": "implementer", "provider": "ai-deals", "model": "auto", "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1024, "diskBytes": 1024}}]
    });
    if let Some(publication) = publication {
        lane["publication"] = publication;
    }
    lane
}

fn write_config(root: &Path, lanes: Vec<Value>) -> TestResult<PathBuf> {
    let path = root.join("fleet.json");
    fs::write(&path, serde_json::to_vec(&json!({"active": true, "policy": policy(), "lanes": lanes}))?)?;
    Ok(path)
}

fn launch(
    root: &Path,
    config: &Path,
    factory: &Factory,
    tools: &Path,
    pr_head: &str,
) -> TestResult<Output> {
    let home = root.join("home");
    fs::create_dir_all(&home)?;
    let actual_git = std::env::split_paths(&std::env::var_os("PATH").ok_or("PATH is not set")?)
        .map(|directory| directory.join("git"))
        .find(|candidate| candidate.is_file())
        .ok_or("git executable path unavailable")?;
    let pr_json = json!({"state":"OPEN", "headRefOid":pr_head, "headRefName":"feature", "baseRefName":"main"}).to_string();
    let git_config = root.join("gitconfig");
    fs::write(&git_config, "[user]\n\tname = Merge Scope Test\n\temail = merge-scope@example.invalid\n")?;
    let original_path = std::env::var("PATH").map_err(|error| format!("PATH is unavailable: {error}"))?;
    let path = format!("{}:{original_path}", tools.display());
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-merge"))
        .args(["merge", "--once"])
        .env("HOME", home)
        .env("PATH", path)
        .env("GIT_REAL", actual_git)
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("SCARLETT_TEST_PR_JSON", pr_json)
        .env("SCARLETT_FLEET_CONFIG", config)
        .env("FACTORY_URL", &factory.url)
        .current_dir(root)
        .output()?;
    Ok(output)
}

fn main_sha(bare: &Path) -> TestResult<String> {
    let output = Command::new("git")
        .args(["--git-dir"])
        .arg(bare)
        .args(["rev-parse", "refs/heads/main"])
        .output()?;
    if !output.status.success() {
        return Err(format!("read local remote main: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[test]
fn lane_without_publication_does_not_publish_its_approved_card() -> TestResult {
    let tree = TempTree::new()?;
    let root = tree.path();
    let (checkout, bare, head) = repository(root)?;
    let base = main_sha(&bare)?;
    let tools = compile_tools(root)?;
    let factory = Factory::start(Some(PUBLISHED_PROJECT), head.clone())?;
    let config = write_config(
        root,
        vec![lane(root, "no-publication", PUBLISHED_PROJECT, &checkout, &root.join("state.json"), None)],
    )?;
    let output = launch(root, &config, &factory, &tools, &head)?;
    assert!(output.status.success(), "merge --once failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(main_sha(&bare)?, base, "approved work for a lane without publication must not advance the local remote");
    assert!(
        factory.requests()?.is_empty(),
        "configured fleet with no publication opt-in must not fall through to legacy project processing: {:?}",
        factory.requests()?
    );
    Ok(())
}

#[test]
fn project_name_mismatch_never_publishes_to_configured_target() -> TestResult {
    let tree = TempTree::new()?;
    let root = tree.path();
    let (checkout, bare, head) = repository(root)?;
    let base = main_sha(&bare)?;
    let tools = compile_tools(root)?;
    let factory = Factory::start(Some(OTHER_PROJECT), head.clone())?;
    let mut mismatched_lane = lane(
        root,
        "published-lane",
        PUBLISHED_PROJECT,
        &checkout,
        &root.join("published-state.json"),
        Some(json!({"target": TARGET, "base": "main"})),
    );
    mismatched_lane["projectName"] = json!("Different Factory project name");
    let config = write_config(root, vec![mismatched_lane])?;
    let output = launch(root, &config, &factory, &tools, &head)?;
    assert!(!output.status.success(), "project identity mismatch must fail closed: {}", String::from_utf8_lossy(&output.stdout));
    assert_eq!(main_sha(&bare)?, base, "project identity mismatch must never advance the local target remote");
    let requested = factory.requests()?;
    assert!(requested.iter().any(|request| request == "/web/factory/projects"), "configured project identity was not validated against Factory: {requested:?}");
    assert!(requested.iter().all(|request| !request.contains("/work-items")), "work items were queried despite project identity mismatch: {requested:?}");
    Ok(())
}

#[test]
fn explicit_publication_lane_merges_to_its_local_remote() -> TestResult {
    let tree = TempTree::new()?;
    let root = tree.path();
    let (checkout, bare, head) = repository(root)?;
    let base = main_sha(&bare)?;
    let tools = compile_tools(root)?;
    let factory = Factory::start(Some(PUBLISHED_PROJECT), head.clone())?;
    let config = write_config(
        root,
        vec![lane(
            root,
            "published-lane",
            PUBLISHED_PROJECT,
            &checkout,
            &root.join("state.json"),
            Some(json!({"target": TARGET, "base": "main"})),
        )],
    )?;
    let output = launch(root, &config, &factory, &tools, &head)?;
    assert!(output.status.success(), "merge --once failed: {} {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let published = main_sha(&bare)?;
    assert_ne!(published, base, "explicitly permitted publication did not update the fake remote");
    let parent_output = Command::new("git").args(["--git-dir"]).arg(&bare).args(["rev-list", "--parents", "-n", "1", &published]).output()?;
    if !parent_output.status.success() {
        return Err(format!("read published commit parents: {}", String::from_utf8_lossy(&parent_output.stderr)).into());
    }
    let parents = String::from_utf8(parent_output.stdout)?;
    let parents = parents.split_whitespace().collect::<Vec<_>>();
    assert_eq!(parents.len(), 3, "published result must be the two-parent merge commit");
    assert_eq!(parents[1], base, "publication must use the configured target's original base");
    assert_eq!(parents[2], head, "publication must include the approved head");
    assert!(factory.requests()?.iter().filter(|request| request.contains(PUBLISHED_PROJECT)).count() >= 2, "approval must be revalidated after the gate");
    Ok(())
}
