use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";

const TOOL_STUB: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

fn main() {
    let tool = env::args().next().and_then(|path| Path::new(&path).file_name().map(|name| name.to_string_lossy().into_owned())).unwrap_or_default();
    let args: Vec<String> = env::args().skip(1).collect();
    let root = env::var("FIXTURE_ROOT").unwrap_or_default();
    match tool.as_str() {
        "git" => {
            let output = Command::new(env::var("GIT_REAL").unwrap_or_default()).args(&args).stdin(Stdio::null()).output();
            let Ok(output) = output else { std::process::exit(2) };
            let _ = std::io::stdout().write_all(&output.stdout);
            let _ = std::io::stderr().write_all(&output.stderr);
            if !output.status.success() {
                eprintln!("fixture git failed: args={args:?} cwd={:?} status={}", env::current_dir(), output.status);
            }
            if args.first().map(String::as_str) == Some("push") && output.status.success() {
                let log = Path::new(&root).join("pushes.log");
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) {
                    let _ = writeln!(file, "{}", args.join(" "));
                }
                if env::var_os("PAUSE_AFTER_PUSH").is_some() {
                    let _ = fs::write(Path::new(&root).join("push-finished"), "done");
                    while !Path::new(&root).join("release-push").exists() {
                        thread::sleep(Duration::from_millis(5));
                    }
                    let _ = fs::write(Path::new(&root).join("push-wrapper-finished"), "done");
                }
            }
            std::process::exit(output.status.code().unwrap_or(1));
        }
        "gh" => print!("{}", env::var("PR_JSON").unwrap_or_default()),
        "moon" => {
            if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(Path::new(&root).join("gates.log")) {
                let _ = writeln!(log, "{}", args.join(" "));
            }
        }
        "jj" => {
            if args.first().map(String::as_str) == Some("root") {
                if let Ok(path) = env::current_dir() { print!("{}", path.display()); }
            }
        }
        "flock" => {
            let status = Command::new(env::var("REAL_FLOCK").unwrap_or_default()).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            std::process::exit(status.ok().and_then(|status| status.code()).unwrap_or(2));
        }
        _ => std::process::exit(2),
    }
}
"#;

struct TempTree(PathBuf);

impl TempTree {
    fn new() -> TestResult<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = std::env::temp_dir().join(format!("scarlett-merge-restart-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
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

struct FactoryServer {
    url: String,
    stopping: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FactoryServer {
    fn start(root: &Path, head: &str) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let request_log = root.to_path_buf();
        let head = head.to_owned();
        let worker = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => respond_factory(stream, &request_log, &head),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        Ok(Self { url: format!("http://{address}"), stopping, thread: Some(worker) })
    }

    fn stop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for FactoryServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn respond_factory(mut stream: TcpStream, root: &Path, head: &str) {
    let mut request = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).unwrap_or(0) > 0 {
        request.push(byte[0]);
        if request.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let request = String::from_utf8_lossy(&request);
    if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(root.join("factory.log")) {
        let _ = writeln!(log, "{}", request.lines().next().unwrap_or_default());
    }
    let body = if request.starts_with("GET /web/factory/projects ") {
        json!({"projects":[{"id":PROJECT,"name":"restart"}]}).to_string()
    } else {
        let items = if request.contains(PROJECT) {
            vec![json!({"id":"restart-card","title":"approved","stages":["review"],"metadata":{"openPullRequestNumber":7,"pullRequestHeadSha":head,"reviewVerdict":"approve","reviewedHeadSha":head,"reviewedPullRequestNumber":7}})]
        } else {
            Vec::new()
        };
        json!({"workItems":items}).to_string()
    };
    let response = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let _ = stream.write_all(response.as_bytes());
}

fn git(root: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("git").args(args).current_dir(root).output()?;
    if !output.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn compile_tools(root: &Path) -> TestResult<()> {
    let source = root.join("tool-stub.rs");
    let binary = root.join("tool-stub");
    fs::write(&source, TOOL_STUB)?;
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(compiler).args(["--edition", "2024", "-o"]).arg(&binary).arg(&source).output()?;
    if !output.status.success() {
        return Err(format!("compile tool fixture: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let mut permissions = fs::metadata(&binary)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&binary, permissions)?;
    for name in ["git", "gh", "moon", "jj", "flock"] {
        fs::hard_link(&binary, root.join(name)).or_else(|_| fs::copy(&binary, root.join(name)).map(|_| ()))?;
    }
    Ok(())
}

fn create_repository(root: &Path) -> TestResult<(PathBuf, PathBuf, String)> {
    let origin = root.join("origin.git");
    let seed = root.join("seed");
    let checkout = root.join("checkout");
    fs::create_dir_all(&seed)?;
    let _ = Command::new("git").args(["init", "--bare", "--initial-branch=main"]).arg(&origin).output()?;
    git(&seed, &["init", "--initial-branch=main"])?;
    git(&seed, &["config", "user.name", "Restart Test"])?;
    git(&seed, &["config", "user.email", "restart@example.invalid"])?;
    fs::write(seed.join("main.txt"), "main\n")?;
    git(&seed, &["add", "main.txt"])?;
    git(&seed, &["commit", "-m", "initial main"])?;
    git(&seed, &["remote", "add", "origin", origin.to_str().ok_or("origin path is not UTF-8")?])?;
    git(&seed, &["push", "origin", "main"])?;
    git(&seed, &["checkout", "-b", "feature"])?;
    fs::write(seed.join("feature.txt"), "approved feature\n")?;
    git(&seed, &["add", "feature.txt"])?;
    git(&seed, &["commit", "-m", "approved feature"])?;
    git(&seed, &["push", "origin", "HEAD:refs/pull/7/head"])?;
    let head = git(&seed, &["rev-parse", "HEAD"])?.trim().to_owned();
    git(&seed, &["checkout", "main"])?;
    git(&seed, &["clone", origin.to_str().ok_or("origin path is not UTF-8")?, checkout.to_str().ok_or("checkout path is not UTF-8")?])?;
    git(&checkout, &["config", "user.name", "Restart Test"])?;
    git(&checkout, &["config", "user.email", "restart@example.invalid"])?;
    Ok((checkout, origin, head))
}

fn write_config(root: &Path, checkout: &Path) -> TestResult<PathBuf> {
    let state_file = root.join("feeder-state.json");
    let path = root.join("fleet.json");
    let config = json!({
        "active": true,
        "policy": {"globalCap": 4, "solLowAutoRatio": 99, "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 4096, "diskBytes": 4096}},
        "lanes": [{
            "key":"restart", "projectName":"restart", "projectId":PROJECT, "projectPrefix":"restart",
            "modelPrefix":"test", "repoId":"restart/repository", "checkout":checkout, "stateFile":state_file,
            "owner":"restart", "ownerId":"owner-restart", "workspaceRoot":root.join("workspace"),
            "gpuSlots":1, "maxActive":1, "maxParked":1,
            "pressure":{"lowDiskBytes":0,"lowMemoryBytes":0,"sampleIntervalSecs":5,"maxAgeSecs":15},
            "routes":[{"role":"implementer","provider":"ai-deals","model":"auto","resources":{"builds":1,"gpuSlots":1,"memoryBytes":1024,"diskBytes":1024}}],
            "publication":{"target":"restart/repository","base":"main"}
        }]
    });
    fs::write(&path, serde_json::to_vec(&config)?)?;
    Ok(path)
}

fn wait_for(path: &Path, duration: Duration, child: &mut ManagedChild, stdout: &Path, stderr: &Path) -> TestResult<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if path.exists() {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            return Err(format!("merger exited before {} (status {status}): stdout={} stderr={}", path.display(),
                fs::read_to_string(stdout)?, fs::read_to_string(stderr)?).into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(format!("timed out waiting for {}: stdout={} stderr={}", path.display(),
        fs::read_to_string(stdout)?, fs::read_to_string(stderr)?).into())
}

struct ManagedChild(Child);

impl Deref for ManagedChild {
    type Target = Child;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ManagedChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_child(child: &mut Child, duration: Duration) -> TestResult<std::process::ExitStatus> {
    let end = Instant::now() + duration;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= end {
            child.kill()?;
            let _ = child.wait()?;
            return Err("timed out waiting for merger process".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn launch(binary: &Path, root: &Path, config: &Path, factory: &str, head: &str, pause_after_push: bool) -> TestResult<ManagedChild> {
    let original_path = std::env::var_os("PATH").unwrap_or_default();
    let tools = std::env::split_paths(&original_path).filter(|dir| dir != root).collect::<Vec<_>>();
    let real_git = tools.iter().map(|dir| dir.join("git")).find(|candidate| candidate.is_file()).ok_or("real git is not on PATH")?;
    let real_flock = tools.iter().map(|dir| dir.join("flock")).find(|candidate| candidate.is_file()).ok_or("real flock is not on PATH")?;
    let path = format!("{}:{}", root.display(), original_path.to_string_lossy());
    let output = File::create(root.join(if pause_after_push { "first.stdout" } else { "restart.stdout" }))?;
    let errors = File::create(root.join(if pause_after_push { "first.stderr" } else { "restart.stderr" }))?;
    let mut command = Command::new(binary);
    command.args(["merge", "--once"])
        .env("HOME", root)
        .env("PATH", path)
        .env("FACTORY_URL", factory)
        .env("SCARLETT_FLEET_CONFIG", config)
        .env("FIXTURE_ROOT", root)
        .env("GIT_REAL", real_git)
        .env("GIT_CONFIG_GLOBAL", root.join("gitconfig"))
        .env("REAL_FLOCK", real_flock)
        .env("PR_JSON", json!({"state":"OPEN","headRefOid":head,"headRefName":"feature","baseRefName":"main"}).to_string())
        .stdout(Stdio::from(output))
        .stderr(Stdio::from(errors));
    if pause_after_push {
        command.env("PAUSE_AFTER_PUSH", "1");
    }
    Ok(ManagedChild(command.spawn()?))
}

#[test]
fn restart_after_remote_acceptance_recovers_without_factory_or_duplicate_publication() -> TestResult {
    let tree = TempTree::new()?;
    let root = tree.path();
    let (checkout, origin, head) = create_repository(root)?;
    let config = write_config(root, &checkout)?;
    fs::write(root.join("gitconfig"), "[user]\n\tname = Restart Test\n\temail = restart@example.invalid\n")?;
    compile_tools(root)?;
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_velvet-merge"));
    let git_config = root.join("gitconfig");
    fs::write(&git_config, "[user]\n\tname = Restart Test\n\temail = restart@example.invalid\n")?;
    let mut factory = FactoryServer::start(root, &head)?;

    let mut first = launch(&binary, root, &config, &factory.url, &head, true)?;
    let pause_result = wait_for(&root.join("push-finished"), Duration::from_secs(30), &mut first,
        &root.join("first.stdout"), &root.join("first.stderr"));
    if pause_result.is_err() {
        let _ = fs::write(root.join("release-push"), "release");
        let _ = wait_child(&mut first, Duration::from_secs(20));
        return pause_result;
    }
    let state_path = root.join("feeder-state.merge.json");
    let backup_state = root.join("pending-state.json");
    fs::rename(&state_path, &backup_state)?;
    fs::create_dir(&state_path)?;
    fs::write(root.join("release-push"), "release")?;
    wait_for(&root.join("push-wrapper-finished"), Duration::from_secs(5), &mut first,
        &root.join("first.stdout"), &root.join("first.stderr"))?;
    let first_status = wait_child(&mut first, Duration::from_secs(20))?;
    fs::remove_dir(&state_path)?;
    fs::rename(&backup_state, &state_path)?;
    assert!(!first_status.success(), "the final receipt save must fail after remote acceptance");
    let first_output = fs::read_to_string(root.join("first.stdout"))?;
    assert!(first_output.contains("replace merge state"), "the first worker must expose the simulated receipt save failure: {first_output}");
    let pending: serde_json::Value = serde_json::from_slice(&fs::read(&state_path)?)?;
    assert!(pending["pending"].is_object(), "the failed acknowledgement must leave the durable pending publication: {pending}");
    assert_eq!(pending["pending"]["head"], head);
    assert_eq!(pending["pending"]["base"], "main");
    let base_sha = pending["pending"]["base_sha"].as_str().ok_or("pending base SHA was not persisted")?.to_owned();
    let merge_sha = pending["pending"]["merge_sha"].as_str().ok_or("pending merge SHA was not persisted")?;
    let approved_head = pending["pending"]["head"].as_str().ok_or("pending approved head was not persisted")?;
    let gate_count_before_restart = fs::read_to_string(root.join("gates.log"))?.lines().count();
    assert_eq!(gate_count_before_restart, 1, "the original candidate must pass one gate before publication");

    let requests_before_restart = fs::read_to_string(root.join("factory.log"))?.lines().count();
    factory.stop();
    let mut restarted = launch(&binary, root, &config, &factory.url, &head, false)?;
    let status = wait_child(&mut restarted, Duration::from_secs(20))?;
    assert!(status.success(), "offline restart should acknowledge the remotely accepted merge without Factory: {}", fs::read_to_string(root.join("restart.stderr"))?);
    assert_eq!(fs::read_to_string(root.join("factory.log"))?.lines().count(), requests_before_restart, "offline recovery must not call Factory");

    let pushes = fs::read_to_string(root.join("pushes.log"))?;
    assert_eq!(pushes.lines().count(), 1, "recovery must not publish a second time: {pushes}");
    let push_args: Vec<_> = pushes.split_whitespace().collect();
    let pushed_ref = push_args.last().ok_or("push source was not logged")?;
    let pushed_sha = pushed_ref.split(':').next().ok_or("push source SHA was missing")?;
    assert_eq!(pushed_sha, merge_sha, "publication source must be the exact SHA persisted after the gate");
    let remote = origin.to_str().ok_or("origin path is not UTF-8")?;
    let main = git(root, &["--git-dir", remote, "rev-parse", "refs/heads/main"])?;
    assert_eq!(main.trim(), merge_sha, "pending integration identity must match the remote accepted branch head");
    let parents = git(root, &["--git-dir", remote, "rev-list", "--parents", "-n", "1", main.trim()])?;
    let parent_list = parents.split_whitespace().skip(1).collect::<Vec<_>>();
    assert_eq!(parent_list, [base_sha.as_str(), approved_head], "the integration must preserve the exact base-first, approved-head-second parent order: {parents}");
    let feature = git(root, &["--git-dir", remote, "show", "refs/heads/main:feature.txt"])?;
    assert_eq!(feature, "approved feature\n", "the remotely acknowledged merge must contain the approved change");

    let state: serde_json::Value = serde_json::from_slice(&fs::read(&state_path)?)?;
    assert!(state.get("pending").is_none_or(serde_json::Value::is_null), "restart must clear the recovered pending merge: {state}");
    let receipts = state["verified_merges"].as_object().ok_or("recovery did not persist a verified merge receipt")?;
    assert_eq!(receipts.len(), 1, "one acknowledged integration must create exactly one durable receipt");
    let receipt = receipts.values().next().ok_or("verified merge receipt missing")?;
    assert_eq!(receipt["merge_sha"], merge_sha);
    assert_eq!(receipt["lane_key"], "restart");
    assert_eq!(receipt["project_id"], PROJECT);
    assert_eq!(receipt["owner_id"], "owner-restart");
    assert_eq!(receipt["pull_request"], "7");
    assert_eq!(receipt["head_sha"], head);
    assert_eq!(receipt["target"], "restart/repository");
    assert_eq!(receipt["base"], "main");
    assert_eq!(receipt["base_sha"], pending["pending"]["base_sha"]);
    let stdout = fs::read_to_string(root.join("restart.stdout"))?;
    assert!(stdout.contains("recovered verified merge"), "restart should report recovery of the published integration: {stdout}");
    assert_eq!(fs::read_to_string(root.join("gates.log"))?.lines().count(), gate_count_before_restart, "offline recovery must not rerun candidate gates");
    Ok(())
}
