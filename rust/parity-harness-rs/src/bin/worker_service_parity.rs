//! Private-process checks for the shipped feeder and merge service loops.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, getpgid, kill_process, kill_process_group};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const LEGACY: &str = "21db83eb-7ae8-4284-a973-e454bb48c0ef";
const OBSERVE: Duration = Duration::from_secs(2);
const STARTUP: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_FACTORY_PORT: u16 = 4111;
const SIGTERM: i32 = 15;

type Env = BTreeMap<String, String>;

struct Config {
    mode: String,
    flavor: String,
    home: PathBuf,
}

impl Config {
    fn is_feeder(&self) -> bool {
        matches!(self.mode.as_str(), "feeder" | "feeder-default")
    }

    fn tick(&self) -> Duration {
        Duration::from_secs(if self.is_feeder() { 120 } else { 300 })
    }

    fn work(&self) -> PathBuf {
        self.home.join("src/isoloated/vb-automerge")
    }
}

fn run(args: &[&str], cwd: &Path, env: &Env) -> Result<String> {
    let (program, rest) = args.split_first().context("empty command")?;
    let output = Command::new(program)
        .args(rest)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .output()
        .with_context(|| format!("spawn {program}"))?;
    ensure!(
        output.status.success(),
        "{args:?} failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn pid_of(raw: u32) -> Result<Pid> {
    Pid::from_raw(i32::try_from(raw)?).context("invalid pid")
}

fn alive(pid: i32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

fn children(pid: u32) -> Vec<String> {
    fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .map(|text| text.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn wait_for(label: &str, mut predicate: impl FnMut() -> bool) -> Result<()> {
    let deadline = Instant::now() + STARTUP;
    while Instant::now() < deadline {
        if predicate() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(25));
    }
    bail!("timed out waiting for {label}")
}

/// A worker process whose stdout and stderr are merged and drained continuously.
struct Worker {
    child: Child,
    lines: Receiver<String>,
    output: Arc<Mutex<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
    own_group: bool,
}

impl Worker {
    fn start(command: &[&str], cwd: &Path, env: &Env, own_group: bool) -> Result<Self> {
        let (program, rest) = command.split_first().context("empty command")?;
        let (mut reader, writer) = std::io::pipe()?;
        let mut process = Command::new(program);
        process
            .args(rest)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::from(writer.try_clone()?))
            .stderr(Stdio::from(writer));
        if own_group {
            process.process_group(0);
        }
        let child = process
            .spawn()
            .with_context(|| format!("spawn {program}"))?;
        drop(process);
        let (sender, lines) = mpsc::channel();
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&output);
        let reader = thread::spawn(move || {
            let mut buffered = BufReader::new(&mut reader);
            let mut line = Vec::new();
            while let Ok(read) = buffered.read_until(b'\n', &mut line) {
                if read == 0 {
                    break;
                }
                if let Ok(mut all) = sink.lock() {
                    all.extend_from_slice(&line);
                }
                let _ = sender.send(String::from_utf8_lossy(&line).trim_end().to_string());
                line.clear();
            }
        });
        Ok(Self {
            child,
            lines,
            output,
            reader: Some(reader),
            own_group,
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn running(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    fn signal(&self, signal: Signal) -> Result<()> {
        kill_process(pid_of(self.pid())?, signal)?;
        Ok(())
    }

    fn wait(&mut self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Reap the worker and collect everything it wrote.
    fn collect(&mut self) -> String {
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let bytes = self
            .output
            .lock()
            .map(|all| all.clone())
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn kill_group(&self) {
        if let Ok(pid) = pid_of(self.pid()) {
            let _ = if self.own_group {
                kill_process_group(pid, Signal::KILL)
            } else {
                kill_process(pid, Signal::KILL)
            };
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill_group();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn stop(worker: &mut Worker, label: &str) -> Result<String> {
    let live = children(worker.pid());
    ensure!(
        live.is_empty(),
        "{label} had live children before SIGTERM: {live:?}"
    );
    worker.signal(Signal::TERM)?;
    let Some(status) = worker.wait(STOP_TIMEOUT)? else {
        worker.kill_group();
        worker.collect();
        bail!("{label} did not stop/reap within 5 seconds");
    };
    let output = worker.collect();
    ensure!(
        status.signal() == Some(SIGTERM),
        "{label} SIGTERM status={status}: {}",
        output
            .chars()
            .rev()
            .take(400)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    );
    let left = children(worker.pid());
    ensure!(left.is_empty(), "{label} left child processes: {left:?}");
    Ok(output)
}

fn environment(home: &Path) -> Env {
    let home_text = home.display().to_string();
    [
        ("HOME", home_text.clone()),
        ("PATH", format!("{home_text}/bin:/usr/bin:/bin")),
        ("LC_ALL", "C".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_ALLOW_PROTOCOL", "file".into()),
        ("GIT_AUTHOR_NAME", "Parity Fixture".into()),
        ("GIT_AUTHOR_EMAIL", "fixture@example.test".into()),
        ("GIT_COMMITTER_NAME", "Parity Fixture".into()),
        ("GIT_COMMITTER_EMAIL", "fixture@example.test".into()),
        ("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z".into()),
        ("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z".into()),
        ("FIXTURE_ROOT", home_text),
        ("RUST_BACKTRACE", "0".into()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect()
}

fn write_executable(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn merge_repo(config: &Config, env: &Env) -> Result<(PathBuf, String)> {
    let home = &config.home;
    let coord = home.join("src/velvet-ballistics");
    let remote = home.join("origin.git");
    fs::create_dir_all(home.join("bin"))?;
    fs::create_dir_all(&coord)?;
    fs::create_dir_all(config.work())?;
    let git = |args: &[&str], cwd: &Path| -> Result<String> {
        let mut command = vec!["/usr/bin/git"];
        command.extend_from_slice(args);
        run(&command, cwd, env)
    };
    let remote_text = remote.display().to_string();
    git(
        &["init", "--bare", "--initial-branch=main", &remote_text],
        home,
    )?;
    git(&["init", "--initial-branch=main"], &coord)?;
    git(&["remote", "add", "origin", &remote_text], &coord)?;
    fs::write(coord.join("base"), "base\n")?;
    git(&["add", "."], &coord)?;
    git(&["commit", "-m", "base"], &coord)?;
    git(&["push", "origin", "main"], &coord)?;
    git(&["checkout", "-b", "lane-1"], &coord)?;
    fs::write(coord.join("pr-1"), "fixture pull request\n")?;
    git(&["add", "pr-1"], &coord)?;
    git(&["commit", "-m", "pr-1"], &coord)?;
    let head = git(&["rev-parse", "HEAD"], &coord)?;
    git(&["push", "origin", "HEAD:refs/pull/1/head"], &coord)?;
    git(&["checkout", "main"], &coord)?;
    fs::write(home.join("effects"), "")?;
    write_executable(
        &home.join("bin/gh"),
        "#!/bin/sh\nset -eu\nprintf \"view %s\\n\" \"$3\" >> \"$FIXTURE_ROOT/effects\"\nprintf '{\"state\":\"OPEN\",\"headRefOid\":\"%s\",\"headRefName\":\"lane-1\",\"baseRefName\":\"main\"}\\n' \"$FIXTURE_HEAD\"\n",
    )?;
    let mut script =
        String::from("#!/bin/sh\nset -eu\nprintf \"gate start\\n\" >> \"$FIXTURE_ROOT/effects\"\n");
    if matches!(config.mode.as_str(), "merge-active" | "merge-group-active") {
        script.push_str(concat!(
            "sleep 60 &\n",
            "child=$!\n",
            "printf \"gate stdout marker\\n\"\n",
            "printf \"gate stderr marker\\n\" >&2\n",
            "printf \"%s %s\\n\" \"$$\" \"$child\" > \"$FIXTURE_ROOT/gate.pids.tmp\"\n",
            "mv \"$FIXTURE_ROOT/gate.pids.tmp\" \"$FIXTURE_ROOT/gate.pids\"\n",
            "wait \"$child\"\n",
        ));
    } else {
        script.push_str(
            "sleep 1\nprintf \"gate end\\n\" >> \"$FIXTURE_ROOT/effects\"\necho \"fixture gate failed\" >&2\nexit 1\n",
        );
    }
    write_executable(&home.join("bin/moon"), &script)?;
    Ok((coord, head))
}

/// Loopback Factory stand-in that serves one fixture card and records request paths.
struct Fixture {
    port: u16,
    events: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl Fixture {
    fn start(port: u16, mode: &str, head: &str) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .with_context(|| format!("bind fixture on {port}"))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let events = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, flag, mode, head) = (
            Arc::clone(&events),
            Arc::clone(&stop),
            mode.to_string(),
            head.to_string(),
        );
        let accept = thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (seen, mode, head) = (Arc::clone(&seen), mode.clone(), head.clone());
                        thread::spawn(move || {
                            let _ = serve(stream, &seen, &mode, &head);
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Ok(Self {
            port,
            events,
            stop,
            accept: Some(accept),
        })
    }

    fn paths(&self) -> Vec<String> {
        self.events
            .lock()
            .map(|all| all.clone())
            .unwrap_or_default()
    }

    fn count(&self) -> usize {
        self.events.lock().map(|all| all.len()).unwrap_or(0)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.0 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn serve(
    mut stream: TcpStream,
    events: &Mutex<Vec<String>>,
    mode: &str,
    head: &str,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
    }
    let mut parts = request_line.split_whitespace();
    let (method, path) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("").to_string(),
    );
    if method != "GET" {
        return respond(
            &mut stream,
            "501 Unsupported method",
            "text/plain",
            b"unsupported",
        );
    }
    if let Ok(mut all) = events.lock() {
        all.push(path.clone());
    }
    if mode == "feeder-default" && path == "/web/config/models" {
        return respond(
            &mut stream,
            "503 Service Unavailable",
            "text/plain",
            b"unavailable",
        );
    }
    if path != format!("/web/factory/projects/{PROJECT}/work-items")
        && path != format!("/web/factory/projects/{LEGACY}/work-items")
    {
        return respond(&mut stream, "404 Not Found", "text/plain", b"not found");
    }
    let card = json!({
        "id": "fixture-1", "title": "Fixture", "stages": ["review"],
        "metadata": {
            "openPullRequestNumber": 1, "pullRequestHeadSha": head,
            "reviewedPullRequestNumber": 1, "reviewedHeadSha": head.to_uppercase(),
            "reviewVerdict": "approve",
        },
    });
    respond(
        &mut stream,
        "200 OK",
        "application/json",
        json!({ "workItems": [card] }).to_string().as_bytes(),
    )
}

fn exists(path: &Path) -> bool {
    path.exists()
}

fn active_merge(
    config: &Config,
    command: &[&str],
    coord: &Path,
    env: &Env,
    state: &Path,
) -> Result<()> {
    let home = &config.home;
    let flavor = &config.flavor;
    let git_dir = home.join("origin.git").display().to_string();
    let remote_main = ["/usr/bin/git", "--git-dir", &git_dir, "rev-parse", "main"];
    let remote_refs = [
        "/usr/bin/git",
        "--git-dir",
        &git_dir,
        "for-each-ref",
        "--format=%(refname) %(objectname)",
    ];
    let before = run(&remote_main, home, env)?;
    let refs_before = run(&remote_refs, home, env)?;
    let mut worker = Worker::start(command, coord, env, true)?;
    let group_mode = config.mode == "merge-group-active";
    let pid_file = home.join("gate.pids");
    let mut gate_pids: Vec<i32> = Vec::new();

    let checked = (|| -> Result<(bool, bool)> {
        wait_for(&format!("{flavor} active merge gate"), || exists(&pid_file))?;
        gate_pids = fs::read_to_string(&pid_file)?
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        if gate_pids.len() != 2 || worker.running()?.is_some() {
            bail!("{flavor} worker not running with the expected gate tree");
        }
        if group_mode {
            for pid in &gate_pids {
                if getpgid(Some(pid_of(u32::try_from(*pid)?)?))?
                    .as_raw_nonzero()
                    .get()
                    != i32::try_from(worker.pid())?
                {
                    bail!("{flavor} active gate is outside the worker process group");
                }
            }
            kill_process_group(pid_of(worker.pid())?, Signal::TERM)?;
        } else {
            worker.signal(Signal::TERM)?;
        }
        let status = worker
            .wait(STOP_TIMEOUT)?
            .context("worker did not exit within 5 seconds of SIGTERM")?;
        if status.signal() != Some(SIGTERM) {
            bail!("{flavor} SIGTERM status={status}");
        }
        if group_mode {
            wait_for(
                &format!("{flavor} gate group termination and reaping"),
                || gate_pids.iter().all(|pid| !alive(*pid)),
            )?;
        }
        let (gate_alive, child_alive) = (alive(gate_pids[0]), alive(gate_pids[1]));
        let effects = fs::read_to_string(home.join("effects"))?;
        let effect_lines: Vec<&str> = effects.lines().collect();
        if effect_lines != ["view 1", "gate start"]
            || exists(state)
            || run(&remote_main, home, env)? != before
            || run(&remote_refs, home, env)? != refs_before
        {
            bail!("{flavor} active gate changed remote/state or ran extra work: {effect_lines:?}");
        }
        let work = config.work();
        let parents = run(
            &["/usr/bin/git", "rev-list", "--parents", "-n", "1", "HEAD"],
            &work,
            env,
        )?;
        let parents: Vec<&str> = parents.split_whitespace().collect();
        let fixture_head = env.get("FIXTURE_HEAD").map(String::as_str).unwrap_or("");
        if parents.len() != 3 || parents[1..] != [before.as_str(), fixture_head] {
            bail!("{flavor} gate did not see the unpushed merge: {parents:?}");
        }
        Ok((gate_alive, child_alive))
    })();

    // Only the fixture group started above; never leave its children running.
    worker.kill_group();
    let output = worker.collect();
    let cleanup = wait_for(&format!("{flavor} gate fixture cleanup"), || {
        gate_pids.iter().all(|pid| !alive(*pid))
    });
    let (gate_alive, child_alive) = checked?;
    cleanup?;

    let result = json!({
        "childAliveAfterSignal": child_alive,
        "gateAliveAfterSignal": gate_alive,
        "stderrReachedWorkerOutput": output.contains("gate stderr marker"),
        "stdoutReachedWorkerOutput": output.contains("gate stdout marker"),
    });
    if flavor == "typescript" {
        let expected_alive = !group_mode;
        let expected = json!({
            "childAliveAfterSignal": expected_alive,
            "gateAliveAfterSignal": expected_alive,
            "stderrReachedWorkerOutput": false,
            "stdoutReachedWorkerOutput": false,
        });
        ensure!(
            result == expected,
            "shipped active-gate behavior changed: {result}"
        );
    }
    fs::write(home.join("active-gate.json"), format!("{result}\n"))?;
    println!(
        "{flavor} {}: SIGTERM=reaped remote_refs_unchanged=yes no_state_write=yes no_spurious_completion=yes {result}",
        config.mode
    );
    Ok(())
}

fn worker_command<'a>(
    config: &Config,
    typescript_script: &'a str,
    subcommand: &'a str,
) -> Vec<&'a str> {
    if config.flavor == "typescript" {
        vec!["/runtime/node", typescript_script, subcommand]
    } else {
        vec!["/runtime/worker", subcommand]
    }
}

fn merge(config: &Config, env: &mut Env) -> Result<()> {
    let flavor = &config.flavor;
    let (coord, head) = merge_repo(config, env)?;
    let port = if config.mode == "merge-default" {
        DEFAULT_FACTORY_PORT
    } else {
        0
    };
    let fixture = Fixture::start(port, &config.mode, &head)?;
    env.insert("FIXTURE_HEAD".into(), head.clone());
    env.insert(
        "TMPDIR".into(),
        config.work().join("target/t").display().to_string(),
    );
    if config.mode != "merge-default" {
        env.insert(
            "FACTORY_URL".into(),
            format!("http://127.0.0.1:{}", fixture.port),
        );
    }
    let command = worker_command(config, "/lab/source/scripts/velvet-merge.ts", "merge");
    let state = config.home.join(".local/state/scarlett/velvet-merge.json");
    if matches!(config.mode.as_str(), "merge-active" | "merge-group-active") {
        return active_merge(config, &command, &coord, env, &state);
    }
    let started = Instant::now();
    let mut worker = Worker::start(&command, &coord, env, false)?;
    let effects = config.home.join("effects");
    let gate_count = || {
        fs::read_to_string(&effects)
            .map(|text| text.matches("gate end").count())
            .unwrap_or(0)
    };
    wait_for(&format!("{flavor} first merge pass"), || gate_count() >= 2)?;
    let effect_text = fs::read_to_string(&effects)?;
    let views = effect_text.lines().filter(|line| *line == "view 1").count();
    ensure!(
        views == 1 && gate_count() == 2,
        "{flavor} expected exactly one merge and its two gates: {:?}",
        effect_text.lines().collect::<Vec<_>>()
    );
    let elapsed = started.elapsed();
    ensure!(
        elapsed < config.tick(),
        "{flavor} initial pass was not immediate: {:.2}s",
        elapsed.as_secs_f64()
    );
    let key = format!("#1@{}", head.to_lowercase());
    wait_for(&format!("{flavor} merge state write"), || exists(&state))?;
    let saved: Value = serde_json::from_str(&fs::read_to_string(&state)?)?;
    ensure!(
        saved
            .get("deferred")
            .and_then(|deferred| deferred.get(&key))
            .is_some_and(truthy),
        "{flavor} missing deferred key {key}: {saved}"
    );
    stop(&mut worker, &format!("{flavor} first start"))?;
    let effects_before = fs::read_to_string(&effects)?;
    let mut restarted = Worker::start(&command, &coord, env, false)?;
    wait_for(&format!("{flavor} deferred-skip restart pass"), || {
        fixture.count() >= 4
    })?;
    thread::sleep(OBSERVE);
    if let Some(status) = restarted.running()? {
        bail!("{flavor} restart exited: {status}");
    }
    ensure!(
        fs::read_to_string(&effects)? == effects_before,
        "{flavor} restart repeated merge or gate effects"
    );
    ensure!(
        fixture.count() == 4,
        "{flavor} expected exactly one deferred-skip restart pass, got {} fixture reads",
        fixture.count()
    );
    stop(&mut restarted, &format!("{flavor} restart"))?;
    println!(
        "{flavor} {}: immediate_pass={:.3}s deferred_key={key} restart_no_repeat=yes observe={}s SIGTERM=reaped",
        config.mode,
        elapsed.as_secs_f64(),
        OBSERVE.as_secs()
    );
    Ok(())
}

/// Python truthiness for the saved deferred entry.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(true) => true,
    }
}

fn mtime_ns(path: &Path) -> Result<u128> {
    Ok(fs::metadata(path)?
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos())
}

fn feeder(config: &Config, env: &mut Env) -> Result<()> {
    let flavor = &config.flavor;
    let home = &config.home;
    fs::create_dir_all(home.join("bin"))?;
    let coord = home.join("src/velvet-ballistics");
    fs::create_dir_all(&coord)?;
    let state = home.join(".local/state/scarlett/velvet-feeder.json");
    if let Some(parent) = state.parent() {
        fs::create_dir_all(parent)?;
    }
    let expected = json!({
        "settled": {"fixture-card": "closed"},
        "retried": {"fixture-retry": "fixture-value"},
        "reported": {"fixture-report": "fixture-value"},
    });
    fs::write(
        &state,
        format!("{}\n", serde_json::to_string_pretty(&expected)?),
    )?;
    let command = worker_command(config, "/lab/source/scripts/velvet-factory.ts", "feed");
    let fixture = if config.mode == "feeder-default" {
        Some(Fixture::start(DEFAULT_FACTORY_PORT, &config.mode, "")?)
    } else {
        env.insert("FACTORY_URL".into(), "http://127.0.0.1:9".into());
        None
    };
    env.insert(
        "TMPDIR".into(),
        config.work().join("target/t").display().to_string(),
    );
    for turn in ["first start", "restart"] {
        let before = mtime_ns(&state)?;
        let started = Instant::now();
        let mut worker = Worker::start(&command, &coord, env, false)?;
        let deadline = started + STARTUP;
        let mut lines: Vec<String> = Vec::new();
        let mut finished_naturally = true;
        while Instant::now() < deadline {
            if let Some(status) = worker.running()? {
                bail!("{flavor} feeder exited early: {status}; {lines:?}");
            }
            match worker
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) => {
                    let done = line.contains("pass failed:") || line.ends_with("pass completed");
                    lines.push(line);
                    if done {
                        finished_naturally = false;
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    finished_naturally = false;
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        ensure!(
            !finished_naturally,
            "{flavor} feeder produced no immediate pass: {lines:?}"
        );
        ensure!(
            started.elapsed() < config.tick(),
            "{flavor} feeder first pass was not immediate"
        );
        let after_pass = mtime_ns(&state)?;
        thread::sleep(OBSERVE);
        if let Some(status) = worker.running()? {
            bail!("{flavor} feeder exited before tick: {status}");
        }
        ensure!(
            mtime_ns(&state)? == after_pass,
            "{flavor} feeder wrote state again during bounded no-second-pass observation"
        );
        ensure!(
            after_pass > before,
            "{flavor} feeder did not persist state on {turn}"
        );
        stop(&mut worker, &format!("{flavor} feeder {turn}"))?;
        if let Some(fixture) = &fixture {
            let wanted =
                vec!["/web/config/models".to_string(); if turn == "first start" { 1 } else { 2 }];
            ensure!(
                fixture.paths() == wanted,
                "{flavor} {} expected {wanted:?}, got {:?}",
                config.mode,
                fixture.paths()
            );
        }
        let actual: Value = serde_json::from_str(&fs::read_to_string(&state)?)?;
        if let Some(map) = expected.as_object() {
            for (key, value) in map {
                ensure!(
                    actual.get(key) == Some(value),
                    "{flavor} feeder lost {key}: {actual}"
                );
            }
        }
        println!(
            "{flavor} {} {turn}: immediate_pass=yes no_second_pass_observed={}s state_preserved=yes SIGTERM=reaped; full cadence not verified",
            config.mode,
            OBSERVE.as_secs()
        );
    }
    Ok(())
}

fn real_main(config: &Config) -> Result<()> {
    let source_name = if config.is_feeder() {
        "scripts/velvet-factory.ts"
    } else {
        "scripts/velvet-merge.ts"
    };
    let digest = Sha256::digest(fs::read(Path::new("/lab/source").join(source_name))?);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    println!(
        "{} {}: staged_source_sha256={hex}",
        config.flavor, config.mode
    );
    std::io::stdout().flush()?;
    let mut env = environment(&config.home);
    match config.mode.as_str() {
        "merge" | "merge-default" | "merge-active" | "merge-group-active" => {
            merge(config, &mut env)
        }
        "feeder" | "feeder-default" => feeder(config, &mut env),
        other => bail!("unknown worker mode: {other}"),
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(mode), Some(flavor), Some(home)) =
        (args.first(), args.get(1), std::env::var_os("HOME"))
    else {
        eprintln!("usage: worker-service-parity <mode> <flavor> (HOME must be set)");
        return std::process::ExitCode::from(2);
    };
    let config = Config {
        mode: mode.clone(),
        flavor: flavor.clone(),
        home: PathBuf::from(home),
    };
    match real_main(&config) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("worker-service-parity: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
