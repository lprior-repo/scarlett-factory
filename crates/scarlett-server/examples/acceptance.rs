//! Run the private addition fixture. Only this driver decides which cases constitute a pass.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek};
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

fn proposal() -> Result<String> {
    let mut args = std::env::args_os().skip(2);
    let model = args
        .next()
        .and_then(|arg| arg.into_string().ok())
        .context("missing model")?;
    ensure!(
        !model.is_empty() && args.next().is_none(),
        "unexpected arguments"
    );
    let mut bytes = Vec::new();
    std::io::stdin().take(1_048_577).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1_048_576, "oversized transcript");
    proposal_source(&serde_json::from_slice(&bytes)?, &model)
}

fn proposal_source(transcript: &Value, model: &str) -> Result<String> {
    let mut replies = transcript["messages"]
        .as_array()
        .context("missing transcript")?
        .iter()
        .filter(|m| m["role"] == "assistant");
    let reply = replies.next().context("missing reply")?;
    ensure!(
        replies.next().is_none() && reply["content"]["metadata"]["modelId"] == model,
        "ambiguous reply"
    );
    let mut text = String::new();
    for part in reply["content"]["parts"]
        .as_array()
        .context("missing parts")?
    {
        match part["type"].as_str() {
            Some("text") => text.push_str(part["text"].as_str().context("missing text")?),
            Some("reasoning") => (),
            _ => bail!("unexpected proposal part"),
        }
    }
    let mut expr = text.trim();
    if let Some((first, rest)) = expr.split_once('\n') {
        let n = first
            .bytes()
            .take_while(|&b| Some(&b) == first.as_bytes().first())
            .count();
        if n >= 3 && first.starts_with(['`', '~']) {
            let lang = first[n..].trim_end();
            ensure!(
                lang.eq_ignore_ascii_case("rust") || lang.eq_ignore_ascii_case("rs"),
                "unexpected fence"
            );
            let (body, last) = rest.rsplit_once('\n').context("missing close")?;
            let last = last.trim_start();
            ensure!(
                last.len() >= n && last.bytes().all(|b| b == first.as_bytes()[0]),
                "wrong fence"
            );
            expr = body.trim();
        }
    } else if expr.starts_with('`') {
        let body = expr.trim_start_matches('`');
        expr = body
            .strip_suffix(&expr[..expr.len() - body.len()])
            .context("bad delimiter")?
            .trim();
    }
    if let Some(body) = expr
        .strip_prefix("pub fn add(a:i32,b:i32)->i32 { ")
        .and_then(|v| v.strip_suffix(" }"))
    {
        expr = body;
    } else if let Some(body) = expr.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
        expr = body.trim();
    }
    let op = expr
        .strip_prefix('a')
        .and_then(|v| v.strip_suffix('b'))
        .context("bad operands")?
        .trim();
    ensure!(matches!(op, "+" | "-" | "*" | "/"), "bad operator");
    Ok(format!("pub fn add(a:i32,b:i32)->i32 {{ a {op} b }}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn transcript(text: &str) -> Value {
        json!({"messages":[{"role":"assistant","content":{"metadata":{"modelId":"live"},"parts":[{"type":"text","text":text}]}}]})
    }
    #[test]
    fn proposal_binds_the_expression_to_one_live_reply() {
        for expr in [
            "a+b",
            "`{ a + b }`",
            "```Rust\r\na + b\r\n```",
            "~~~rs\na + b\n~~~~",
            "pub fn add(a:i32,b:i32)->i32 { a + b }",
        ] {
            assert_eq!(
                proposal_source(&transcript(expr), "live").unwrap(),
                "pub fn add(a:i32,b:i32)->i32 { a + b }"
            );
        }
        for expr in [
            "a+b; side_effect()",
            "{{a+b}}",
            "``a+b`",
            "```rust\na+b\n~~~",
            "a + b\nexplanation",
        ] {
            assert!(proposal_source(&transcript(expr), "live").is_err());
        }
        let mut mixed = transcript("a+b");
        assert!(proposal_source(&mixed, "other").is_err());
        mixed["messages"]
            .as_array_mut()
            .unwrap()
            .push(transcript("a-b")["messages"][0].take());
        assert!(proposal_source(&mixed, "live").is_err());
    }
}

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
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("proposal")) {
        return match proposal() {
            Ok(source) => {
                println!("{source}");
                ExitCode::SUCCESS
            }
            Err(_) => {
                eprintln!(
                    "Rejected fixture proposal: invalid model, transcript or Rust expression"
                );
                ExitCode::FAILURE
            }
        };
    }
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
