use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const COMMAND_STUB: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn main() {
    let mut args = env::args();
    let Some(argv0) = args.next() else { std::process::exit(2) };
    let Some(tool_name) = Path::new(&argv0).file_name() else { std::process::exit(2) };
    let tool = tool_name.to_string_lossy().into_owned();
    let args: Vec<String> = args.collect();
    match tool.as_str() {
        "git" => {
            if let Ok(tmpdir) = env::var("TMPDIR") {
                let _ = fs::create_dir_all(tmpdir);
            }
            if args.first().map(String::as_str) == Some("push") {
                if let Ok(path) = env::var("PUSH_LOG") {
                    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                        let _ = writeln!(file, "{}", args.join(" "));
                    }
                }
            }
            let real_git = match env::var("GIT_REAL") { Ok(value) => value, Err(_) => std::process::exit(1) };
            let output = Command::new(&real_git)
                .args(&args)
                .stdin(Stdio::null())
                .output();
            match output {
                Ok(output) => {
                    let _ = std::io::stdout().write_all(&output.stdout);
                    let _ = std::io::stderr().write_all(&output.stderr);
                    if !output.status.success() {
                        eprintln!("fixture git failed: GIT_REAL={real_git} args={args:?} cwd={:?} status={}", env::current_dir(), output.status);
                    }
                    std::process::exit(output.status.code().map_or(1, |code| code));
                }
                Err(error) => {
                    eprintln!("fixture git delegation failed (GIT_REAL={real_git}): {error}");
                    std::process::exit(2);
                }
            }
        }
        "gh" => {
            match env::var("PR_JSON") {
                Ok(value) => println!("{value}"),
                Err(_) => std::process::exit(1),
            }
        }
        "jj" => {
            if args.first().map(String::as_str) == Some("root") {
                if let Ok(cwd) = env::current_dir() {
                    println!("{}", cwd.display());
                }
            }
        }
        "moon" => {
            let root = match env::var("RACE_DIR") { Ok(value) => value, Err(_) => std::process::exit(1) };
            let gate = Path::new(&root).join(format!("gate-{}", std::process::id()));
            let _ = fs::write(gate, "entered");
            let release = Path::new(&root).join("release-gate");
            let until = Instant::now() + Duration::from_secs(30);
            while !release.exists() && Instant::now() < until {
                thread::sleep(Duration::from_millis(10));
            }
            if !release.exists() {
                std::process::exit(1);
            }
        }
        _ => std::process::exit(2),
    }
}
"#;

struct TempTree(PathBuf);

impl TempTree {
    fn new() -> TestResult<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = std::env::temp_dir().join(format!("scarlett-merge-race-{}-{stamp}", std::process::id()));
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

struct CapturedChild {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Drop for CapturedChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl CapturedChild {
    fn spawn(binary: &Path, home: &Path, config: &Path, factory: &str, head: &str, envs: &[(&str, &str)]) -> TestResult<Self> {
        let name = format!("process-{}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
        let stdout = home.join(format!("{name}.out"));
        let stderr = home.join(format!("{name}.err"));
        let output = File::create(&stdout)?;
        let errors = File::create(&stderr)?;
        let mut command = Command::new(binary);
        command.args(["merge", "--once"])
            .env("HOME", home)
            .env("PATH", envs.iter().find(|(key, _)| *key == "PATH").map_or("", |(_, value)| value))
            .env("FACTORY_URL", factory)
            .env("SCARLETT_FLEET_CONFIG", config)
            .env("RACE_DIR", home)
            .env("PUSH_LOG", home.join("pushes.log"))
            .env("PR_JSON", json!({"state":"OPEN","headRefOid":head,"headRefName":"feature","baseRefName":"main"}).to_string())
            .stdout(Stdio::from(output))
            .stderr(Stdio::from(errors));
        for (key, value) in envs.iter().filter(|(key, _)| *key != "PATH") {
            command.env(key, value);
        }
        Ok(Self { child: command.spawn()?, stdout, stderr })
    }

    fn wait_until(&mut self, limit: Duration) -> TestResult<bool> {
        let until = Instant::now() + limit;
        loop {
            if self.child.try_wait()?.is_some() {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(mut self, limit: Duration) -> TestResult<ProcessOutput> {
        let ended = self.wait_until(limit)?;
        if !ended {
            let _ = self.child.kill();
        }
        let status = self.child.wait()?;
        Ok(ProcessOutput {
            status,
            stdout: fs::read_to_string(&self.stdout)?,
            stderr: fs::read_to_string(&self.stderr)?,
        })
    }
}

struct ProcessOutput {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

struct GateRelease(PathBuf);

impl Drop for GateRelease {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "release");
    }
}

fn executable_on_path(name: &str) -> TestResult<PathBuf> {
    let path = std::env::var_os("PATH").ok_or("PATH is not set")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!("{name} is not on PATH").into())
}

fn git(cwd: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("git").args(args).current_dir(cwd).output()?;
    if !output.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn compile_commands(root: &Path) -> TestResult<PathBuf> {
    let source = root.join("command-stub.rs");
    let binary = root.join("command-stub");
    fs::write(&source, COMMAND_STUB)?;
    let compiler = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), |value| value);
    let output = Command::new(compiler).args(["--edition", "2024", "-o"]).arg(&binary).arg(&source).output()?;
    if !output.status.success() {
        return Err(format!("compile command fixture: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let mut permissions = fs::metadata(&binary)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&binary, permissions)?;
    for tool in ["git", "gh", "jj", "moon"] {
        fs::hard_link(&binary, root.join(tool)).or_else(|_| fs::copy(&binary, root.join(tool)).map(|_| ()))?;
        fs::set_permissions(root.join(tool), fs::metadata(&binary)?.permissions())?;
    }
    Ok(binary)
}

fn create_repository(root: &Path) -> TestResult<(PathBuf, PathBuf, String, String)> {
    let origin = root.join("origin.git");
    let seed = root.join("seed");
    let checkout = root.join("checkout");
    fs::create_dir_all(&seed)?;
    git(root, &["init", "--bare", "--initial-branch=main", origin.to_str().ok_or("origin path is not UTF-8")?])?;
    git(&seed, &["init", "--initial-branch=main"])?;
    git(&seed, &["config", "user.name", "Race Test"])?;
    git(&seed, &["config", "user.email", "race@example.invalid"])?;
    fs::write(seed.join("main.txt"), "main\n")?;
    git(&seed, &["add", "main.txt"])?;
    git(&seed, &["commit", "-m", "initial main"])?;
    git(&seed, &["remote", "add", "origin", origin.to_str().ok_or("origin path is not UTF-8")?])?;
    git(&seed, &["push", "origin", "main"])?;
    let base = git(&seed, &["rev-parse", "HEAD"])?.trim().to_owned();
    git(&seed, &["checkout", "-b", "feature"])?;
    fs::write(seed.join("feature.txt"), "approved feature\n")?;
    git(&seed, &["add", "feature.txt"])?;
    git(&seed, &["commit", "-m", "approved feature"])?;
    let head = git(&seed, &["rev-parse", "HEAD"])?.trim().to_owned();
    git(&seed, &["push", "origin", "HEAD:refs/pull/7/head"])?;
    git(&seed, &["checkout", "main"])?;
    git(&seed, &["clone", origin.to_str().ok_or("origin path is not UTF-8")?, checkout.to_str().ok_or("checkout path is not UTF-8")?])?;
    git(&checkout, &["config", "user.name", "Race Test"])?;
    git(&checkout, &["config", "user.email", "race@example.invalid"])?;
    Ok((checkout, origin, head, base))
}

struct FactoryServer {
    url: String,
    stopping: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for FactoryServer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_factory(project: &'static str, head: String) -> TestResult<FactoryServer> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let stopping = Arc::new(AtomicBool::new(false));
    let thread_stopping = Arc::clone(&stopping);
    let server = thread::spawn(move || {
        while !thread_stopping.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => respond(stream, project, &head),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
    });
    Ok(FactoryServer {
        url: format!("http://{address}"),
        stopping,
        thread: Some(server),
    })
}

fn respond(mut stream: TcpStream, project: &str, head: &str) {
    let mut request = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) | Err(_) => break,
            Ok(_) => request.push(byte[0]),
        }
        if request.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let request = String::from_utf8_lossy(&request);
    let path = request.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("");
    let (status, body) = if path == "/web/factory/projects" {
        ("200 OK", json!({"projects":[{"id":project,"name":"race"}]}).to_string())
    } else if path == format!("/web/factory/projects/{project}/work-items") {
        ("200 OK", json!({"workItems":[{"id":"race-card","title":"approved","stages":["review"],"metadata":{"openPullRequestNumber":7,"pullRequestHeadSha":head,"reviewVerdict":"approve","reviewedHeadSha":head,"reviewedPullRequestNumber":7}}]}).to_string())
    } else {
        ("404 Not Found", json!({"error":"unexpected Factory request"}).to_string())
    };
    let response = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let _ = stream.write_all(response.as_bytes());
}

fn gate_entered(home: &Path, child: &mut CapturedChild, limit: Duration) -> TestResult<()> {
    let until = Instant::now() + limit;
    loop {
        let entered = fs::read_dir(home)?.filter_map(|entry| entry.ok()).any(|entry| entry.file_name().to_string_lossy().starts_with("gate-"));
        if entered {
            return Ok(());
        }
        if let Some(status) = child.child.try_wait()? {
            return Err(format!("first merger exited before gate (status {status}): stdout={} stderr={}",
                fs::read_to_string(&child.stdout)?, fs::read_to_string(&child.stderr)?).into());
        }
        if Instant::now() >= until {
            return Err(format!("first merger did not enter the gate: stdout={} stderr={}",
                fs::read_to_string(&child.stdout)?, fs::read_to_string(&child.stderr)?).into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn config_file(root: &Path, checkout: &Path) -> TestResult<PathBuf> {
    let config = root.join("fleet.json");
    let state = root.join("feeder-state.json");
    let checkout = checkout.canonicalize()?;
    let workspace = checkout.parent().ok_or("checkout has no parent")?.join("lane-workspace");
    fs::create_dir_all(&workspace)?;
    let value = json!({
        "active": true,
        "policy": {
            "globalCap": 99,
            "solLowAutoRatio": 99,
            "budgets": {"builds": 99, "gpuSlots": 99, "memoryBytes": 1000000000, "diskBytes": 1000000000}
        },
        "lanes": [{
            "key": "race",
            "projectName": "race",
            "projectId": PROJECT,
            "projectPrefix": "p",
            "modelPrefix": "m",
            "repoId": "repo-id",
            "ownerId": "owner-id",
            "owner": "owner",
            "workspaceRoot": workspace,
            "checkout": checkout,
            "stateFile": state,
            "gpuSlots": 1,
            "maxActive": 8,
            "maxParked": 8,
            "pressure": {"lowDiskBytes": 1, "lowMemoryBytes": 1, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
            "routes": [{"role":"implementer", "provider":"ai-deals", "model":"auto", "resources":{"builds":1, "gpuSlots":1, "memoryBytes":1, "diskBytes":1}}],
            "publication": {"target":"race/repository", "base":"main"}
        }]
    });
    fs::write(&config, serde_json::to_vec(&value)?)?;
    Ok(config)
}

#[test]
fn two_mergers_publish_one_update_for_same_configured_target() -> TestResult {
    let tree = TempTree::new()?;
    let root = tree.path();
    let (checkout, origin, head, base) = create_repository(root)?;
    let config = config_file(root, &checkout)?;
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_velvet-merge"));
    compile_commands(root)?;
    let real_git = executable_on_path("git")?;
    let git_config = root.join("gitconfig");
    fs::write(&git_config, "[user]\n\tname = Merge Race Test\n\temail = merge-race@example.invalid\n")?;
    let original_path = std::env::var("PATH").map_err(|_| "PATH is not set")?;
    let path = format!("{}:{original_path}", root.display());
    let factory = serve_factory(PROJECT, head.clone())?;
    let _release_gate = GateRelease(root.join("release-gate"));
    let mut first = CapturedChild::spawn(&binary, root, &config, &factory.url, &head, &[("PATH", &path), ("GIT_REAL", real_git.to_str().ok_or("git path is not UTF-8")?), ("GIT_CONFIG_GLOBAL", git_config.to_str().ok_or("git config path is not UTF-8")?)])?;
    let gate_result = gate_entered(root, &mut first, Duration::from_secs(20));
    if gate_result.is_err() {
        return gate_result;
    }
    let mut second = CapturedChild::spawn(&binary, root, &config, &factory.url, &head, &[("PATH", &path), ("GIT_REAL", real_git.to_str().ok_or("git path is not UTF-8")?), ("GIT_CONFIG_GLOBAL", git_config.to_str().ok_or("git config path is not UTF-8")?)])?;
    let second_exited_while_first_gated = second.wait_until(Duration::from_secs(10))?;
    fs::write(root.join("release-gate"), "release")?;
    let first_output = first.finish(Duration::from_secs(35))?;
    let second_output = second.finish(Duration::from_secs(35))?;
    assert!(second_exited_while_first_gated, "competing merger did not skip the held target lock");
    assert!(first_output.status.success(), "first merger failed: {} {}", first_output.stdout, first_output.stderr);
    assert!(second_output.status.success(), "competing merger failed: {} {}", second_output.stdout, second_output.stderr);
    let merged = [first_output.stdout.as_str(), second_output.stdout.as_str()].iter().filter(|output| output.contains("merged into main")).count();
    assert_eq!(merged, 1, "exactly one process should report the integration");
    let pushes = fs::read_to_string(root.join("pushes.log"))?;
    assert_eq!(pushes.lines().count(), 1, "only one git push may reach the target: {pushes}");
    let push = pushes.lines().next().ok_or("missing push invocation")?;
    assert!(push.starts_with("push origin --force-with-lease=refs/heads/main:"), "push must lease the configured base at its fetched value: {push}");
    let remote_text = origin.to_str().ok_or("origin path is not UTF-8")?;
    let remote_head = git(root, &["--git-dir", remote_text, "rev-parse", "refs/heads/main"])?;
    assert!(push.ends_with(&format!(" {}:refs/heads/main", remote_head.trim())), "push source must be the exact immutable published SHA and target the configured base: {push}");
    let parents = git(root, &["--git-dir", remote_text, "rev-list", "--parents", "-n", "1", remote_head.trim()])?;
    let parent_shas: Vec<&str> = parents.split_whitespace().skip(1).collect();
    assert_eq!(parent_shas, [base, head], "published merge must have exactly the original base and approved head as its parents");
    assert_eq!(git(root, &["--git-dir", remote_text, "show", "refs/heads/main:main.txt"])?, "main\n");
    assert_eq!(git(root, &["--git-dir", remote_text, "show", "refs/heads/main:feature.txt"])?, "approved feature\n");
    Ok(())
}

