use std::env;
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

struct ProcessOutput {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl ProcessOutput {
    fn forward(&self) -> Result<()> {
        std::io::stdout().write_all(&self.stdout)?;
        std::io::stderr().write_all(&self.stderr)?;
        Ok(())
    }
}

fn assert_approved_cards_503(output: &ProcessOutput) -> Result<i32> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let evidence = format!("{stdout}\n{stderr}");
    let expected = format!("work items of {WORK_PROJECT} -> 503");
    if output.code != 1 || !evidence.contains("pass failed:") || !evidence.contains(&expected) {
        return Err(format!(
            "approved-cards-503 parity assertion failed: expected exit 1 and pass-failed evidence for {expected}; got exit {}",
            output.code
        )
        .into());
    }
    Ok(output.code)
}

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

const WORK_PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
const LEGACY_WORK_PROJECT: &str = "21db83eb-7ae8-4284-a973-e454bb48c0ef";

const GH: &str = r##"#!/bin/sh
set -eu
case "$1 $2" in
  'pr view')
    test "$#" = 7
    test "$4 $5 $6 $7" = '-R lprior-repo/velvet-ballistics --json state,headRefOid,headRefName,baseRefName'
    printf 'view %s\n' "$3" >> "$FIXTURE_ROOT/effects"
    case "$3" in
      1) printf '%s\n' "$FIXTURE_PR_ONE" ;;
      2) printf '%s\n' "$FIXTURE_PR_TWO" ;;
      *) exit 65 ;;
    esac ;;
  'pr comment')
    test "$#" = 7
    test "$4 $5 $6" = '-R lprior-repo/velvet-ballistics --body'
    printf 'comment %s\n%s\n' "$3" "$7" >> "$FIXTURE_ROOT/effects" ;;
  *) exit 65 ;;
esac
"##;

const MOON: &str = r##"#!/bin/sh
set -eu
test "$#" = 1 && test "$1" = ci
test -d "$TMPDIR"
case "$(git log -1 --format=%s)" in
  'Merge pull request #'*) scope=merge ;;
  *) scope=main ;;
esac
printf 'gate %s\n' "$scope" >> "$FIXTURE_ROOT/effects"
case "$FIXTURE_SCENARIO:$scope" in
  failing-head:merge)
    i=1
    while [ "$i" -le 80 ]; do
      printf 'fixture gate diagnostic %s\n' "$i" >&2
      i=$((i + 1))
    done
    exit 1 ;;
  red-main:*|red-retry:*) printf 'fixture gate failed: %s\n' "$scope" >&2; exit 1 ;;
esac
"##;

struct Lab {
    home: PathBuf,
    checkout: PathBuf,
    remote: PathBuf,
    state_file: PathBuf,
    bin: PathBuf,
    entry: PathBuf,
    oracle: Option<PathBuf>,
    env: Vec<(String, String)>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

impl Lab {
    fn create(entry: PathBuf, oracle: Option<PathBuf>, scenario: &str) -> Result<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let home = env::temp_dir().join(format!("scarlett-merge-{}-{nanos}", process::id()));
        fs::create_dir(&home)?;
        let bin = home.join("bin");
        let host_path = env::var("PATH").unwrap_or_default();
        let env = [
            ("PATH", format!("{}:{host_path}", bin.display())),
            ("HOME", home.display().to_string()),
            (
                "XDG_CONFIG_HOME",
                home.join(".config").display().to_string(),
            ),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_AUTHOR_NAME", "Parity Fixture".into()),
            ("GIT_AUTHOR_EMAIL", "fixture@example.test".into()),
            ("GIT_COMMITTER_NAME", "Parity Fixture".into()),
            ("GIT_COMMITTER_EMAIL", "fixture@example.test".into()),
            ("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z".into()),
            ("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z".into()),
            ("GIT_ALLOW_PROTOCOL", "file".into()),
            ("LC_ALL", "C".into()),
            ("FIXTURE_ROOT", home.display().to_string()),
            ("FIXTURE_SCENARIO", scenario.into()),
            ("SCARLETT_VELVET_LEGACY_TARGET", "1".into()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        Ok(Self {
            checkout: home.join("src").join("velvet-ballistics"),
            remote: home.join("origin.git"),
            state_file: home.join(".local/state/scarlett/velvet-merge.json"),
            bin,
            home,
            entry: absolute(&entry)?,
            oracle,
            env,
        })
    }

    fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.env.iter_mut().find(|(name, _)| name == key) {
            Some(slot) => slot.1 = value,
            None => self.env.push((key.to_owned(), value)),
        }
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.checkout)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn worker(&self, args: &[&str]) -> Result<ProcessOutput> {
        let mut command = match &self.oracle {
            Some(node) => {
                let mut command = Command::new(node);
                command.arg(&self.entry);
                command
            }
            None => Command::new(&self.entry),
        };
        let output = command
            .args(args)
            .current_dir(&self.checkout)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .output()?;
        let result = ProcessOutput {
            code: output
                .status
                .code()
                .ok_or("merge worker terminated by signal")?,
            stdout: output.stdout,
            stderr: output.stderr,
        };
        result.forward()?;
        Ok(result)
    }
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(env::current_dir()?.join(path))
    }
}

fn guard() -> Result<()> {
    if env::var("SCARLETT_PARITY_LOCAL_GIT").as_deref() != Ok("yes") {
        return Err(
            "Run inside the isolated merge-worker lab (SCARLETT_PARITY_LOCAL_GIT=yes).".into(),
        );
    }
    for line in fs::read_to_string("/proc/net/dev")?.lines().skip(2) {
        let name = line.split(':').next().unwrap_or_default().trim();
        if name != "lo" {
            return Err(format!(
                "refusing to run with non-loopback interface {name}; use the --unshare-net lab"
            )
            .into());
        }
    }
    Ok(())
}

fn write_script(path: &Path, body: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(path)?;
    file.write_all(body.as_bytes())?;
    Ok(())
}

fn optional_text(path: &Path) -> Result<String> {
    match fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn seed(lab: &Lab, scenario: &str) -> Result<[String; 2]> {
    fs::create_dir_all(&lab.checkout)?;
    fs::create_dir(&lab.bin)?;
    fs::create_dir_all(lab.home.join("src/isoloated"))?;
    let remote = lab.remote.to_string_lossy().into_owned();
    lab.git(&["init", "--bare", "--initial-branch=main", &remote])?;
    lab.git(&["init", "--initial-branch=main"])?;
    lab.git(&["remote", "add", "origin", &remote])?;
    fs::write(lab.checkout.join("common"), "base\n")?;
    lab.git(&["add", "."])?;
    lab.git(&["commit", "-m", "base"])?;
    let base = lab.git(&["rev-parse", "HEAD"])?;
    lab.git(&["push", "origin", "main"])?;
    let mut heads = Vec::with_capacity(2);
    for number in [1u32, 2] {
        lab.git(&["checkout", "--detach", &base])?;
        let file = if scenario == "conflict" && number == 1 {
            "common".to_owned()
        } else {
            format!("pr-{number}")
        };
        fs::write(lab.checkout.join(&file), format!("pull {number}\n"))?;
        lab.git(&["add", &file])?;
        lab.git(&["commit", "-m", &format!("pr-{number}")])?;
        heads.push(lab.git(&["rev-parse", "HEAD"])?);
        lab.git(&["push", "origin", &format!("HEAD:refs/pull/{number}/head")])?;
    }
    lab.git(&["checkout", "main"])?;
    if scenario == "conflict" {
        fs::write(lab.checkout.join("common"), "main\n")?;
        lab.git(&["add", "common"])?;
        lab.git(&["commit", "-m", "conflicting main"])?;
        lab.git(&["push", "origin", "main"])?;
    }
    let [first, second]: [String; 2] = heads.try_into().map_err(|_| "expected two pull heads")?;
    Ok([first, second])
}

fn pr(number: u32, head: &str, state: &str) -> String {
    format!(
        r#"{{"state":"{state}","headRefOid":"{head}","headRefName":"lane-{number}","baseRefName":"main"}}"#
    )
}

fn card(number: u32, head: &str, stages: &[&str], reviewed: u32) -> String {
    let stages = stages
        .iter()
        .map(|stage| format!("\"{stage}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"id":"fixture-{number}","title":"Fixture {number}","stages":[{stages}],"metadata":{{"openPullRequestNumber":{number},"pullRequestHeadSha":"{head}","reviewedPullRequestNumber":{reviewed},"reviewedHeadSha":"{}","reviewVerdict":"approve"}}}}"#,
        head.to_uppercase()
    )
}

fn start_factory(lab: &mut Lab, scenario: &str, one: &str, two: &str) -> Result<()> {
    let prefix = "/web/factory/projects/";
    let paths = [
        format!("{prefix}{WORK_PROJECT}/work-items"),
        format!("{prefix}{LEGACY_WORK_PROJECT}/work-items"),
    ];
    let boards: [Vec<String>; 2] = match scenario {
        "no-approval" => [
            vec![card(1, one, &["review"], 2)],
            vec![card(2, two, &["done"], 2)],
        ],
        "approved" => [
            vec![card(1, one, &["review"], 1)],
            vec![card(2, two, &["review"], 2)],
        ],
        _ => [vec![], vec![card(1, one, &["review"], 1)]],
    };
    let routes: Arc<Vec<(String, String, u16)>> = Arc::new(
        paths
            .into_iter()
            .zip(boards)
            .enumerate()
            .map(|(index, (path, cards))| {
                let status = if scenario == "approved-cards-503" && index == 0 {
                    503
                } else {
                    200
                };
                (
                    path,
                    format!(r#"{{"workItems":[{}]}}"#, cards.join(",")),
                    status,
                )
            })
            .collect(),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let routes = Arc::clone(&routes);
            thread::spawn(move || serve(stream, &routes));
        }
    });
    lab.set("FACTORY_URL", format!("http://127.0.0.1:{port}"));
    Ok(())
}

fn serve(mut stream: TcpStream, routes: &[(String, String, u16)]) {
    let mut request = Vec::new();
    let mut chunk = [0u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") && request.len() < 65536 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => request.extend_from_slice(&chunk[..read]),
        }
    }
    let head = String::from_utf8_lossy(&request);
    let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
    let (method, target) = (parts.next(), parts.next());
    let board = target.and_then(|target| routes.iter().find(|(path, _, _)| path == target));
    let response = match (method, board) {
        (Some("GET"), Some((_, body, status))) => {
            let reason = if *status == 503 {
                "Service Unavailable"
            } else {
                "OK"
            };
            format!(
                "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
        }
        _ => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned(),
    };
    let _ = stream.write_all(response.as_bytes());
}

fn effects(lab: &Lab) -> Result<()> {
    let remote = lab.remote.to_string_lossy().into_owned();
    let main = lab.git(&["--git-dir", &remote, "rev-parse", "main"])?;
    let parents = lab
        .git(&["show", "-s", "--format=%P", &main])?
        .split(' ')
        .filter(|parent| !parent.is_empty())
        .count();
    let tree = lab.git(&["ls-tree", "-r", &main])?;
    let subject = lab.git(&["show", "-s", "--format=%s", &main])?;
    println!("origin main {main}: {subject} ({parents} parents)\n{tree}");
    let output = optional_text(&lab.home.join("effects"))?;
    let state = optional_text(&lab.state_file)?;
    let commands = if output.is_empty() {
        "(none)\n"
    } else {
        &output
    };
    let state = if state.is_empty() { "(none)\n" } else { &state };
    let text = format!("commands:\n{commands}state:\n{state}");
    println!("{}", text.trim_end());
    Ok(())
}

fn run(lab: &mut Lab, scenario: &str, worker_args: &[&str]) -> Result<i32> {
    if scenario == "usage" {
        fs::create_dir_all(&lab.checkout)?;
        return Ok(lab.worker(worker_args)?.code);
    }
    let [one, two] = seed(lab, scenario)?;
    write_script(&lab.bin.join("gh"), GH)?;
    write_script(&lab.bin.join("moon"), MOON)?;
    let (first_head, closed) = (
        if scenario == "stale" { &two } else { &one },
        scenario == "closed",
    );
    lab.set(
        "FIXTURE_PR_ONE",
        pr(1, first_head, if closed { "CLOSED" } else { "OPEN" }),
    );
    lab.set("FIXTURE_PR_TWO", pr(2, &two, "OPEN"));
    if scenario == "moved" {
        lab.git(&[
            "push",
            "--force",
            "origin",
            &format!("{two}:refs/pull/1/head"),
        ])?;
    }
    start_factory(lab, scenario, &one, &two)?;

    let first = lab.worker(&["merge", "--once"])?;
    if scenario == "approved-cards-503" {
        return assert_approved_cards_503(&first);
    }
    if first.code != 0 {
        return Ok(first.code);
    }
    if matches!(
        scenario,
        "conflict" | "red-main" | "failing-head" | "red-retry"
    ) {
        if scenario == "red-retry" {
            fs::write(lab.checkout.join("advanced"), "advanced\n")?;
            lab.git(&["add", "advanced"])?;
            lab.git(&["commit", "-m", "main advanced"])?;
            lab.git(&["push", "origin", "main"])?;
            lab.set("FIXTURE_SCENARIO", "approved");
        }
        let second = lab.worker(&["merge", "--once"])?;
        if second.code != 0 {
            return Ok(second.code);
        }
    }
    effects(lab)?;
    Ok(0)
}

fn real_main() -> Result<i32> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let mut oracle = None;
    if args.first().map(String::as_str) == Some("--oracle") {
        if args.len() < 2 {
            eprintln!(
                "usage: merge-worker-replay [--oracle NODE_BIN] ENTRY [SCENARIO [WORKER_ARGS...]]"
            );
            return Ok(2);
        }
        oracle = Some(PathBuf::from(&args[1]));
        args.drain(..2);
    }
    if args.is_empty() {
        eprintln!(
            "usage: merge-worker-replay [--oracle NODE_BIN] ENTRY [SCENARIO [WORKER_ARGS...]]"
        );
        return Ok(2);
    }
    let entry = PathBuf::from(args.remove(0));
    let scenario = if args.is_empty() {
        "usage".to_owned()
    } else {
        args.remove(0)
    };
    guard()?;
    let oracle = oracle.map(|node| absolute(&node)).transpose()?;
    let mut lab = Lab::create(entry, oracle, &scenario)?;
    let worker_args: Vec<&str> = args.iter().map(String::as_str).collect();
    run(&mut lab, &scenario, &worker_args)
}

fn main() {
    match real_main() {
        Ok(code) => process::exit(code),
        Err(error) => {
            eprintln!("merge-worker-replay: {error}");
            process::exit(1);
        }
    }
}
