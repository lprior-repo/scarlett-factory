//! Run the private addition fixture. Only this driver decides which cases constitute a pass.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

const CASES: [&str; 7] = [
    "publish",
    "reject-unsigned",
    "reject-receipt",
    "reject-stale",
    "reject-expired",
    "reject-policy",
    "reject-authority",
];

fn revision() -> Result<String> {
    let result = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    ensure!(result.status.success(), "missing source revision");
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

fn git(lab: &Path, args: &[&str]) -> Result<String> {
    let result = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(lab.join("trusted-fixture.git"))
        .args(args)
        .output()?;
    ensure!(
        result.status.success(),
        "cannot inspect fixture Git history"
    );
    Ok(String::from_utf8(result.stdout)?.trim_end().to_owned())
}

fn inspect_destination(lab: &Path, mode: &str, record: &Value) -> Result<()> {
    let branch = "refs/heads/scarlett/verified";
    let head = git(lab, &["for-each-ref", "--format=%(objectname)", branch])?;
    let base = git(lab, &["rev-parse", "refs/heads/main"])?;
    ensure!(record["base"] == base, "fixture base changed");
    if mode != "publish" {
        ensure!(head.is_empty(), "rejected destination exists");
        let requests = BufReader::new(fs::File::open(lab.join("requests"))?);
        for line in requests.lines() {
            ensure!(
                !line?.contains("git-receive-pack"),
                "rejected write attempted"
            );
        }
        return Ok(());
    }
    ensure!(record["commit"] == head, "published head mismatch");
    let parents = git(lab, &["show", "-s", "--format=%P", branch])?;
    ensure!(parents == base, "published parent mismatch");
    let tree = git(lab, &["rev-parse", "refs/heads/scarlett/verified^{tree}"])?;
    ensure!(record["tree"] == tree, "published tree mismatch");
    let changed = git(lab, &["diff", "--no-renames", "--name-only", &base, branch])?;
    ensure!(
        changed == "approved-tool-fixture/src/lib.rs",
        "unexpected published paths"
    );
    let protected = git(
        lab,
        &[
            "show",
            "refs/heads/main:approved-tool-fixture/tests/pair.rs",
        ],
    )?;
    ensure!(
        protected == "#[test]\nfn adds_pair() { assert_eq!(approved_tool_fixture::add(3,2), 5); }",
        "protected test mismatch"
    );
    Ok(())
}

fn evidence(lab: &Path, mode: &str, execution: &str) -> Result<Value> {
    let path = lab.join("result.json");
    ensure!(path.metadata()?.len() <= 16384, "oversized witness record");
    let record: Value = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        record["mode"] == mode && record["execution"] == execution,
        "wrong witness mode"
    );
    ensure!(
        record["model"].as_str().is_some_and(|s| !s.is_empty()),
        "missing model"
    );
    for key in ["base", "tree", "commit"] {
        if key == "commit" && mode != "publish" {
            continue;
        }
        let oid = record[key].as_str().context("missing Git identity")?;
        ensure!(
            oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid {key}"
        );
    }
    if mode == "publish" {
        ensure!(
            record["replayed"] == true
                && record["conflict_rejected"] == true
                && record["parent"] == "failed"
                && record["published"] == "passed"
                && record["test"] == "adds_pair",
            "incomplete publication"
        );
    } else {
        ensure!(
            record["branch_created"] == false
                && record["receive_pack"] == false
                && record["terminal"] == "error",
            "incomplete negative control"
        );
    }
    inspect_destination(lab, mode, &record)?;
    Ok(record)
}

fn run_case(mode: &str, execution: &str, target: &Path) -> Result<Value> {
    let start = Instant::now();
    let mut log = tempfile::tempfile()?;
    let status = Command::new("bash")
        .args([
            "scripts/with-compiler.sh",
            "bash",
            "scripts/verified-one.sh",
            mode,
        ])
        .env("SCARLETT_WITNESS_EXECUTION", execution)
        .env("CARGO_TARGET_DIR", target)
        .env_remove("PGDATA")
        .stdout(log.try_clone()?)
        .status()?;
    log.rewind()?;
    let mut first = String::new();
    BufReader::new(log).read_line(&mut first)?;
    let lab = PathBuf::from(
        first
            .trim_end()
            .strip_prefix("Private lab ")
            .context("fixture setup failed before private lab creation")?,
    );
    ensure!(
        lab.parent() == std::env::current_dir()?.parent()
            && lab
                .file_name()
                .is_some_and(|s| s.as_encoded_bytes().starts_with(b"witness.")),
        "unexpected lab location"
    );
    eprintln!("{mode}: {}", lab.display());
    ensure!(status.success(), "fixture exited {status}");
    let record = evidence(&lab, mode, execution)?;
    Ok(json!({"case":mode,"elapsed_ms":start.elapsed().as_millis(),"evidence":record}))
}

fn run(report: &mut Value) -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let execution = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("live") => "live",
        Some("hybrid") => "scripted",
        _ => bail!("usage: acceptance live|hybrid"),
    };
    ensure!(args.next().is_none(), "unexpected extra argument");
    let target = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .context("expected debug/examples")?
        .to_owned();
    ensure!(
        target.ends_with("debug"),
        "build this driver in the debug profile"
    );
    let source = revision()?;
    report["source_head"] = json!(source);
    report["lock_blake3"] = json!(blake3::hash(&fs::read("Cargo.lock")?).to_hex().as_str());
    report["proposal"] = json!("live");
    report["tool_requests"] = json!(execution);
    let mut cases = Vec::with_capacity(CASES.len());
    for mode in CASES {
        let result = run_case(mode, execution, target.parent().context("missing target")?);
        match result {
            Ok(case) => cases.push(case),
            Err(err) => {
                report["cases"] = Value::Array(cases);
                return Err(err.context(mode));
            }
        }
    }
    report["cases"] = Value::Array(cases);
    ensure!(
        revision()? == source,
        "source HEAD changed during acceptance"
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut report = json!({"schema":"scarlett-local-acceptance-v1","passed":false});
    let exit = match run(&mut report) {
        Ok(()) => {
            report["passed"] = json!(true);
            ExitCode::SUCCESS
        }
        Err(err) => {
            report["error"] = json!(format!("{err:#}"));
            ExitCode::FAILURE
        }
    };
    println!("{report}");
    exit
}
