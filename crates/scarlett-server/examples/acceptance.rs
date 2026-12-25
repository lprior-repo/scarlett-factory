//! Run the private addition fixture. Only this driver decides which cases constitute a pass.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Instant;

#[path = "acceptance/calls.rs"]
mod calls;
#[path = "acceptance/git_remote.rs"]
mod git_remote;
#[path = "acceptance/intake.rs"]
mod intake;
#[path = "acceptance/lab.rs"]
mod lab;
#[path = "acceptance/preflight.rs"]
mod preflight;
#[path = "acceptance/proposal.rs"]
mod proposal;
#[path = "acceptance/refusal.rs"]
mod refusal;
#[path = "acceptance/setup.rs"]
mod setup;
#[path = "acceptance/witness.rs"]
mod witness;
use lab::{ChildGuard, Lab, http_status, output};
use witness::verify;

const BRANCH: &str = "scarlett/verified";
const REMOTE: &str = "http://127.0.0.1:45731/trusted-fixture.git";
const TOOLS: [&str; 4] = [
    "factory_read_file",
    "factory_apply_patch",
    "run_cargo_test",
    "factory_publish",
];

const INTERRUPT: &str = "interrupt-before-publish";

const CASES: [&str; 8] = [
    "publish",
    "reject-unsigned",
    "reject-receipt",
    "reject-stale",
    "reject-expired",
    "reject-policy",
    "reject-authority",
    "reject-inference",
];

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
    fn metrics(mode: &str) -> Value {
        let mut record = json!({
            "setup_ms": 10, "model_ms": 20, "provider_ms": 5, "intake_ms": 7,
            "execution_ms": 30, "total_ms": 72,
        });
        if mode == "publish" {
            record["restart_ms"] = json!(4);
            record["replay_ms"] = json!(3);
            record["checkout_ms"] = json!(8);
            record["total_ms"] = json!(87);
        } else if mode == "reject-inference" {
            record.as_object_mut().unwrap().remove("intake_ms");
            record["closeout_ms"] = json!(1);
            record["total_ms"] = json!(66);
        } else {
            record["closeout_ms"] = json!(1);
            record["total_ms"] = json!(73);
        }
        record
    }

    #[test]
    fn metrics_account_for_every_phase_of_the_case() {
        for mode in CASES {
            let record = metrics(mode);
            check_metrics(&record, mode, 10_000).unwrap();
            // Truncation can hide at most one millisecond per phase.
            let mut rounded = record.clone();
            rounded["total_ms"] = json!(record["total_ms"].as_u64().unwrap() + 1);
            check_metrics(&rounded, mode, 10_000).unwrap();
            let mut gap = record.clone();
            gap["total_ms"] = json!(record["total_ms"].as_u64().unwrap() + 50);
            assert!(check_metrics(&gap, mode, 10_000).is_err());
            let mut over = record.clone();
            over["total_ms"] = json!(record["total_ms"].as_u64().unwrap() - 1);
            assert!(check_metrics(&over, mode, 10_000).is_err());
            assert!(check_metrics(&record, mode, 10).is_err());
            for name in phase_names(mode) {
                let mut missing = record.clone();
                missing.as_object_mut().unwrap().remove(*name);
                assert!(check_metrics(&missing, mode, 10_000).is_err(), "{name}");
            }
            let mut stray = record.clone();
            stray["mystery_ms"] = json!(0);
            assert!(check_metrics(&stray, mode, 10_000).is_err());
            let mut instant = record.clone();
            instant["model_ms"] = json!(0);
            instant["total_ms"] = json!(record["total_ms"].as_u64().unwrap() - 20);
            assert!(check_metrics(&instant, mode, 10_000).is_err());
        }
        let mut cross = metrics("reject-policy");
        cross["checkout_ms"] = json!(0);
        assert!(check_metrics(&cross, "reject-policy", 10_000).is_err());
        assert!(check_metrics(&metrics("publish"), "reject-policy", 10_000).is_err());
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

const PUBLISH_PHASES: [&str; 8] = [
    "setup_ms",
    "model_ms",
    "provider_ms",
    "intake_ms",
    "execution_ms",
    "restart_ms",
    "replay_ms",
    "checkout_ms",
];
const REJECT_PHASES: [&str; 6] = [
    "setup_ms",
    "model_ms",
    "provider_ms",
    "intake_ms",
    "execution_ms",
    "closeout_ms",
];
const REFUSAL_PHASES: [&str; 5] = [
    "setup_ms",
    "model_ms",
    "provider_ms",
    "execution_ms",
    "closeout_ms",
];
const INTERRUPT_PHASES: [&str; 6] = [
    "setup_ms",
    "model_ms",
    "provider_ms",
    "intake_ms",
    "execution_ms",
    "closeout_ms",
];

fn phase_names(mode: &str) -> &'static [&'static str] {
    if mode == "publish" {
        &PUBLISH_PHASES
    } else if mode == "reject-inference" {
        &REFUSAL_PHASES
    } else if mode == INTERRUPT {
        &INTERRUPT_PHASES
    } else {
        &REJECT_PHASES
    }
}

/// The per-phase timings must be the exact set for this case, be contiguous (their sum is
/// `total_ms` up to one truncated millisecond per phase), and fit inside the driver's own
/// wall-clock measurement of the whole case.
fn check_metrics(record: &Value, mode: &str, elapsed_ms: u128) -> Result<()> {
    let names = phase_names(mode);
    let object = record
        .as_object()
        .context("witness record is not an object")?;
    for key in object.keys().filter(|key| key.ends_with("_ms")) {
        ensure!(
            key == "total_ms" || names.contains(&key.as_str()),
            "unexpected metric {key}"
        );
    }
    let mut sum = 0_u64;
    for name in names {
        sum = sum
            .checked_add(
                record[*name]
                    .as_u64()
                    .with_context(|| format!("missing metric {name}"))?,
            )
            .context("phase metrics overflow")?;
    }
    let total = record["total_ms"]
        .as_u64()
        .context("missing metric total_ms")?;
    let tolerance = u64::try_from(names.len())?;
    ensure!(
        sum <= total
            && sum
                .checked_add(tolerance)
                .is_some_and(|bound| total < bound),
        "phase metrics sum to {sum} ms but total is {total} ms"
    );
    ensure!(
        record["model_ms"].as_u64() > Some(0) && record["execution_ms"].as_u64() > Some(0),
        "live model and tool execution cannot take zero time"
    );
    ensure!(
        u128::from(total) <= elapsed_ms,
        "case total {total} ms exceeds measured {elapsed_ms} ms"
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
        record["tool_provider"]
            == if execution == "live" {
                "local-live"
            } else {
                "scripted-loopback"
            },
        "wrong tool provider"
    );
    ensure!(
        record["model"].as_str().is_some_and(|s| !s.is_empty()),
        "missing model"
    );
    if mode == INTERRUPT {
        ensure!(
            record["terminal"] == "failed"
                && record["receipt_verified"] == true
                && record["replayed"] == true
                && record["conflict_rejected"] == true
                && record["branch_created"] == false
                && record["receive_pack"] == false,
            "incomplete interrupted worker recovery"
        );
    }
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
    } else if mode != INTERRUPT {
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
    let lab = Lab::new(target, mode, execution)?;
    let record = if mode == "reject-inference" {
        refusal::exercise(&lab, execution)?
    } else {
        witness::exercise(&lab)?;
        evidence(&lab.dir, mode, execution)?
    };
    let elapsed = start.elapsed().as_millis();
    check_metrics(&record, mode, elapsed)?;
    Ok(json!({"case":mode,"elapsed_ms":elapsed,"evidence":record}))
}

fn run(report: &mut Value) -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (requested, execution) = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("live") => ("live", "live"),
        Some("hybrid") => ("hybrid", "scripted"),
        _ => bail!("usage: acceptance live|hybrid [case]"),
    };
    report["mode"] = json!(requested);
    let selected = args.next();
    let modes = match selected.as_ref() {
        None => &CASES[..],
        Some(case) if case == INTERRUPT => &[INTERRUPT][..],
        Some(case) => {
            let index = CASES
                .iter()
                .position(|s| case.to_str() == Some(*s))
                .context("unknown fixture case")?;
            &CASES[index..=index]
        }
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
    let refusal_only = modes == ["reject-inference"];
    report["proposal"] = if refusal_only {
        json!("refusal-fixture")
    } else {
        json!("live")
    };
    report["tool_requests"] = if refusal_only {
        json!("none")
    } else {
        json!(execution)
    };
    let mut cases = Vec::with_capacity(modes.len());
    for &mode in modes {
        let result = run_case(mode, execution, &target);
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
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "git-remote-serve") {
        let served = args
            .next()
            .context("usage: git-remote-serve <lab>")
            .and_then(|lab| {
                git_remote::serve(
                    Path::new(&lab),
                    std::io::stdin().lock(),
                    std::io::stdout().lock(),
                )
            });
        return match served {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err:#}");
                ExitCode::FAILURE
            }
        };
    }
    let mut report = json!({"schema":"scarlett-local-acceptance-v1","passed":false});
    match preflight::start(&mut report) {
        Ok(preflight::Start::Reexecuted(code)) => return code,
        Ok(preflight::Start::Continue) => {}
        Err(err) => {
            report["error"] = json!(format!("{err:#}"));
            println!("{report}");
            return ExitCode::FAILURE;
        }
    }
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
