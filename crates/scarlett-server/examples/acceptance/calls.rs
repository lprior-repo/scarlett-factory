use super::{BRANCH, ChildGuard, Lab, TOOLS, output, verify};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TURN_TIMEOUT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(100);

/// The controller runs confined reads without asking. Every other fixture tool
/// must stop for the operator.
const UNGATED: usize = 1;

fn events(lab: &Lab, port: u16) -> Result<String> {
    fs::read_to_string(lab.file(&format!("events-{port}")))
        .with_context(|| format!("missing event stream for port {port}"))
}

fn parse(raw: &str) -> Vec<Value> {
    raw.lines()
        .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn is_approval(event: &Value) -> bool {
    event["type"] == "tool_approval_required"
}

/// The identity of the first tool call, which must be exactly the fixture's and
/// must have run without an approval request.
fn ungated_call(turn: &[Value], name: &str, fixture: &Value) -> Result<String> {
    let start = turn
        .iter()
        .find(|event| event["type"] == "tool_start")
        .with_context(|| format!("no tool call before {name}"))?;
    ensure!(
        start["toolName"] == name && start["args"] == *fixture,
        "unexpected first call: expected {name} with exact fixture arguments"
    );
    let call = start["toolCallId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("missing tool call ID")?;
    ensure!(
        !turn
            .iter()
            .any(|event| is_approval(event) && event["toolCallId"] == call),
        "{name} unexpectedly asked for approval"
    );
    Ok(call.to_owned())
}

fn branch_absent(lab: &Lab) -> Result<bool> {
    let mut cmd = lab.cmd("git");
    cmd.args(["-C"])
        .arg(lab.file("trusted-fixture.git"))
        .args(["for-each-ref", &format!("refs/heads/{BRANCH}")]);
    Ok(output(&mut cmd)?.trim().is_empty())
}

pub(super) fn approve(
    lab: &Lab,
    port: u16,
    session: &str,
    stream: &mut ChildGuard,
    pin: &str,
    tree: &str,
    lease: &Value,
) -> Result<()> {
    let controller = format!("/api/agent-controller/code/sessions/{session}");
    let mode = lab.mode.as_str();
    let mut calls: Vec<String> = Vec::with_capacity(TOOLS.len());
    let mut args: Vec<Value> = Vec::with_capacity(TOOLS.len());
    for (i, name) in TOOLS.into_iter().enumerate() {
        let fixture = lab.read_json(&format!("a{}", i + 1))?;
        let start = Instant::now();
        let raw;
        loop {
            let text = events(lab, port)?;
            let turn = parse(&text);
            let ready = if i < UNGATED {
                turn.iter()
                    .any(|event| event["type"] == "tool_end" || is_approval(event))
            } else {
                turn.iter().filter(|event| is_approval(event)).count() > i - UNGATED
            };
            if ready {
                raw = text;
                break;
            }
            if text.contains("\"agent_end\"") {
                bail!("turn stopped before {name}");
            }
            stream
                .alive()
                .with_context(|| format!("event stream exited while awaiting {name} approval"))?;
            ensure!(
                start.elapsed() < TURN_TIMEOUT,
                "timed out awaiting {name} approval event"
            );
            sleep(POLL);
        }
        let turn = parse(&raw);
        if i < UNGATED {
            let call = ungated_call(&turn, name, &fixture)?;
            eprintln!("fixture ran {name} without approval");
            calls.push(call);
            args.push(fixture);
            continue;
        }
        let approval = turn
            .iter()
            .filter(|event| is_approval(event))
            .nth(i - UNGATED)
            .with_context(|| format!("timed out awaiting {name} approval event"))?;
        let call = approval["toolCallId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("missing tool call ID")?;
        ensure!(
            approval["toolName"] == name && approval["args"] == fixture,
            "refusing approval {}: expected {name} with exact fixture arguments",
            i + 1
        );
        let call = call.to_string();
        ensure!(
            !calls.contains(&call),
            "reused toolCallId for {name} approval"
        );
        if i == 3 {
            ensure!(
                branch_absent(lab)?,
                "publication branch exists before approval"
            );
            let test = &calls[2];
            let patch = &calls[1];
            let passed = turn.iter().any(|event| {
                event["type"] == "tool_end"
                    && event["toolCallId"] == json!(test)
                    && event["result"]["status"] == "succeeded"
                    && event["result"]["exit_code"] == json!(0)
                    && event["result"]["stdout"].as_str().is_some_and(|stdout| {
                        stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored")
                    })
            });
            ensure!(passed, "cargo test evidence missing before publication");
            let artifact = turn
                .iter()
                .filter(|event| {
                    event["type"] == "tool_end"
                        && event["toolCallId"] == json!(patch)
                        && event["result"]["tree"] == json!(tree)
                })
                .filter_map(|event| event["result"]["artifact_id"].as_str())
                .find(|id| id.len() == 64)
                .context("no published artifact identity for the patch call")?;
            verify(lab, pin, tree, lease, artifact).context("receipt verification")?;
            if mode != "publish" {
                super::witness::apply_signed_rejection(lab, tree, lease)?;
            }
            ensure!(
                branch_absent(lab)?,
                "publication branch appeared during receipt verification"
            );
            if mode == super::INTERRUPT {
                // tool_start announces the request before the approval gate parks.
                let pending = parse(&events(lab, port)?);
                stream.alive()?;
                ensure!(
                    pending.iter().any(|event| {
                        event["type"] == "tool_start"
                            && event["toolCallId"] == call
                            && event["toolName"] == "factory_publish"
                    }) && !pending.iter().any(|event| {
                        event["type"] == "agent_end"
                            || (event["type"] == "tool_end" && event["toolCallId"] == call)
                    }) && !fs::read_to_string(lab.file("requests"))?.contains("git-receive-pack"),
                    "publish was not parked before any write or turn completion"
                );
                return Ok(());
            }
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("system clock")?
            .as_nanos();
        fs::write(lab.file(&format!("time-{}", i + 1)), nanos.to_string())
            .with_context(|| format!("could not record {name} approval time"))?;
        eprintln!("fixture approval {name}");
        let body = json!({"toolCallId":call,"approved":true});
        let response = lab
            .http(port, &format!("{controller}/tool-approval"), Some(&body))
            .with_context(|| format!("controller approval request for {name} failed"))?;
        ensure!(
            response["ok"] == json!(true),
            "controller rejected exact approval for {name}"
        );
        calls.push(call);
        args.push(fixture);
    }
    let start = Instant::now();
    let raw;
    loop {
        let text = events(lab, port)?;
        if text.contains("\"agent_end\"") {
            raw = text;
            break;
        }
        stream
            .alive()
            .with_context(|| format!("stream exited before {mode} completed"))?;
        ensure!(
            start.elapsed() < TURN_TIMEOUT,
            "{mode} turn ended without an agent_end event"
        );
        sleep(POLL);
    }
    let turn = parse(&raw);
    ensure!(
        turn.iter().any(|event| event["type"] == "agent_end"),
        "{mode} turn ended without an agent_end event"
    );
    let approvals: Vec<&Value> = turn.iter().filter(|event| is_approval(event)).collect();
    for i in 0..TOOLS.len() {
        let name = TOOLS[i];
        if i < UNGATED {
            ensure!(
                ungated_call(&turn, name, &args[i])? == calls[i],
                "unapproved tool identity changed for {name}"
            );
        } else {
            let approval = approvals
                .get(i - UNGATED)
                .context(format!("tool approval identity changed for {name}"))?;
            ensure!(
                approval["toolCallId"] == json!(calls[i])
                    && approval["toolName"] == json!(name)
                    && approval["args"] == args[i],
                "tool approval identity changed for {name}"
            );
        }
        if i < 3 {
            ensure!(
                turn.iter()
                    .any(|event| event["type"] == "tool_end"
                        && event["toolCallId"] == json!(calls[i])),
                "missing result for {name}"
            );
        }
    }
    ensure!(
        approvals.len() == TOOLS.len() - UNGATED,
        "turn requested an unexpected number of tool approvals"
    );
    let publish = &calls[3];
    if mode == "publish" {
        ensure!(
            turn.iter()
                .any(|event| event["type"] == "agent_end" && event["reason"] == "complete"),
            "published turn did not report completion"
        );
        ensure!(
            turn.iter().any(|event| event["type"] == "tool_end"
                && event["toolCallId"] == json!(publish)
                && event["result"]["status"] == "published"),
            "publication tool did not report published"
        );
    } else {
        ensure!(
            turn.iter()
                .any(|event| event["type"] == "agent_end" && event["reason"] == "error"),
            "{mode} turn did not end in error"
        );
        ensure!(
            turn.iter().any(|event| event["type"] == "tool_start"
                && event["toolName"] == json!("factory_publish")
                && event["toolCallId"] == json!(publish)),
            "{mode} turn never started the publish tool"
        );
        ensure!(
            !turn
                .iter()
                .any(|event| event["type"] == "tool_end" && event["toolCallId"] == json!(publish)),
            "{mode} turn ended the publish tool"
        );
        ensure!(
            branch_absent(lab)?,
            "{mode} still created the publication branch"
        );
        let requests =
            fs::read_to_string(lab.file("requests")).context("missing git request log")?;
        ensure!(
            !requests.contains("git-receive-pack"),
            "rejected publish contacted receive-pack"
        );
        let expected_rejection = match mode {
            "reject-receipt" => Some("tree"),
            "reject-stale" => Some("stale"),
            "reject-expired" => Some("expiry"),
            "reject-policy" => Some("policy"),
            "reject-authority" => Some("invalid_signature"),
            _ => None,
        };
        if let Some(code) = expected_rejection {
            ensure!(
                lab.sql(&format!(
                    "SELECT count(*) FROM factory_verification_rejections WHERE category='receipt' AND code='{code}'"
                ))? == "1",
                "{mode} did not persist the expected typed receipt rejection {code}"
            );
        }
        if matches!(
            mode,
            "reject-receipt" | "reject-stale" | "reject-expired" | "reject-policy"
        ) {
            let key = fs::read(lab.file("verifier.pub"))?;
            let key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key);
            let tree = lab.read_json("evidence.json")?["tree"]
                .as_str()
                .context("missing rejection receipt tree")?
                .to_owned();
            let bytes = fs::read(lab.file(&format!("receipts/{tree}.json")))?;
            let signature = fs::read(lab.file(&format!("receipts/{tree}.sig")))?;
            key.verify(&bytes, &signature)
                .map_err(|_| anyhow::anyhow!("negative receipt is not validly signed"))?;
        }
    }
    Ok(())
}
