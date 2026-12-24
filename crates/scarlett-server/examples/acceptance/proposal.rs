use super::{BRANCH, ChildGuard, Lab, REMOTE, TOOLS, output, proposal_source};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    process::Command,
    time::{Duration, Instant},
};

const FILE: &str = "approved-tool-fixture/src/lib.rs";

fn has_reply(transcript: &Value) -> bool {
    transcript["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            message["role"] == "assistant"
                && message["content"]["parts"].as_array().is_some_and(|parts| {
                    parts.iter().any(|part| {
                        part["type"] == "text"
                            && part["text"].as_str().is_some_and(|text| !text.is_empty())
                    })
                })
        })
    })
}

const DIAGNOSTIC_LIMIT: usize = 300;
const STREAM: &str = "proposal";
/// Controller turn timeout (600 s) plus grace so its own terminal event can arrive first.
const REPLY_DEADLINE: Duration = Duration::from_secs(615);
const POLL_FIRST: Duration = Duration::from_millis(250);
const POLL_MAX: Duration = Duration::from_secs(2);
/// Bytes of event stream consumed per poll; the read offset only moves forward.
const READ_PER_POLL: u64 = 1 << 20;
const LINE_LIMIT: usize = 1 << 20;
const KIND_LIMIT: usize = 16;
const FAILURE_LIMIT: usize = 8;

/// Incremental reader of the subscribed event stream: never rereads consumed bytes
/// and keeps only bounded summary state.
#[derive(Default)]
struct StreamTail {
    offset: u64,
    partial: Vec<u8>,
    discarding: bool,
    counts: Vec<(String, usize)>,
    failures: Vec<String>,
}

impl StreamTail {
    fn poll(&mut self, lab: &Lab) {
        let Ok(mut file) = fs::File::open(lab.file(&format!("events-{STREAM}"))) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut chunk = Vec::new();
        if file.take(READ_PER_POLL).read_to_end(&mut chunk).is_err() {
            return;
        }
        self.offset += chunk.len() as u64;
        for byte in chunk {
            if byte == b'\n' {
                if !self.discarding {
                    let line = std::mem::take(&mut self.partial);
                    self.record(&line);
                }
                self.partial.clear();
                self.discarding = false;
            } else if !self.discarding {
                if self.partial.len() >= LINE_LIMIT {
                    self.partial.clear();
                    self.discarding = true;
                } else {
                    self.partial.push(byte);
                }
            }
        }
    }

    fn record(&mut self, line: &[u8]) {
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        let Ok(event) = serde_json::from_slice::<Value>(data.trim_ascii_start()) else {
            return;
        };
        let kind = event["type"].as_str().unwrap_or("untyped");
        match self.counts.iter().position(|(name, _)| name == kind) {
            Some(index) => self.counts[index].1 += 1,
            None if self.counts.len() < KIND_LIMIT => self.counts.push((kind.to_owned(), 1)),
            None => {}
        }
        let failure = if kind == "error" {
            Some(format!(
                "error event: {}",
                event["error"].as_str().unwrap_or("provider turn failed")
            ))
        } else if kind == "agent_end" && event["reason"] != "complete" {
            Some(format!(
                "agent_end reason {}",
                event["reason"].as_str().unwrap_or("unknown")
            ))
        } else {
            None
        };
        if let Some(text) = failure
            && self.failures.len() < FAILURE_LIMIT
        {
            self.failures.push(text);
        }
    }

    fn summary(&self) -> String {
        if self.counts.is_empty() {
            return "no stream events".to_owned();
        }
        self.counts
            .iter()
            .map(|(kind, count)| format!("{kind}x{count}"))
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn error_parts(transcript: &Value) -> Vec<&str> {
    transcript["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "assistant")
        .filter_map(|message| message["content"]["parts"].as_array())
        .flatten()
        .filter(|part| part["type"] == "error")
        .map(|part| {
            ["text", "error", "message"]
                .iter()
                .find_map(|key| part[*key].as_str())
                .unwrap_or("error part without text")
        })
        .collect()
}

/// Terminal failure the turn itself reported, if any. Never a fallback.
fn turn_failure(tail: &StreamTail, transcript: &Value) -> Option<String> {
    let mut found: Vec<String> = tail.failures.clone();
    found.extend(
        error_parts(transcript)
            .into_iter()
            .map(|text| format!("persisted error: {text}")),
    );
    (!found.is_empty()).then(|| found.join("; "))
}

fn id_field(value: &Value, field: &[&str]) -> Result<String> {
    let mut cursor = value;
    for key in field {
        cursor = &cursor[key];
    }
    let text = cursor.as_str().context("missing identifier")?;
    ensure!(!text.is_empty(), "empty identifier");
    Ok(text.to_owned())
}

pub(super) fn propose(lab: &Lab, model: &str, pin: &str) -> Result<(String, String, String)> {
    let project = id_field(
        &lab.http(
            4218,
            "/web/factory/projects",
            Some(&json!({"name": "Addition fixture"})),
        )?,
        &["project", "id"],
    )?;
    let path = format!("/web/factory/projects/{project}");
    let card = lab.http(
        4218,
        &format!("{path}/work-items"),
        Some(&json!({"title": "Correct addition", "board": "work"})),
    )?;
    lab.write_json("card", &card)?;
    let item = id_field(&card, &["workItem", "id"])?;
    let title = id_field(&card, &["workItem", "title"])?;
    let sid = format!("fix-{item}");
    let ctrl = "/api/agent-controller/code/sessions";
    lab.write_json(
        "created",
        &lab.http(
            4218,
            ctrl,
            Some(&json!({"sessionId": sid, "resourceId": "local", "threadId": sid})),
        )?,
    )?;
    let worktree = lab.file("worktree");
    let baseline = output(
        lab.cmd("git")
            .arg("-C")
            .arg(lab.file("trusted-fixture.git"))
            .arg("show")
            .arg(format!("{pin}:{FILE}")),
    )?;
    let prompt = format!(
        "{title}. This Rust source fails the test add(3,2) == 5. {baseline} Return only the corrected Rust expression inside the braces, optionally wrapped in Markdown inline backticks or a Rust code fence. No commentary or other code. /no_think"
    );
    fs::write(lab.file("llm-prompt"), format!("{prompt}\n"))?;
    // Diagnostic only: without a subscription the failure text is simply absent.
    let events_stream = lab.stream_as(4218, &sid, STREAM).ok();
    lab.write_json(
        "posted",
        &lab.http(
            4218,
            &format!("{ctrl}/{sid}/messages"),
            Some(&json!({"message": prompt})),
        )?,
    )?;
    let messages = format!("{ctrl}/{sid}/threads/{sid}/messages");
    let mut transcript: Value;
    let mut tail = StreamTail::default();
    let started = Instant::now();
    let deadline = started + REPLY_DEADLINE;
    let mut delay = POLL_FIRST;
    loop {
        transcript = lab.http(4218, &messages, None)?;
        lab.write_json("llm.json", &transcript)?;
        if has_reply(&transcript) {
            break;
        }
        tail.poll(lab);
        if turn_failure(&tail, &transcript).is_some() {
            // Persistence follows the terminal event; read once more for its text.
            if let Ok(latest) = lab.http(4218, &messages, None) {
                lab.write_json("llm.json", &latest)?;
                transcript = latest;
            }
            tail.poll(lab);
            let failure = turn_failure(&tail, &transcript).unwrap_or_default();
            bail!(
                "model turn failed before a reply: {}",
                lab.diagnostic(&failure, DIAGNOSTIC_LIMIT)
            );
        }
        let now = Instant::now();
        if now >= deadline {
            bail!(
                "model produced no assistant reply within the {}s deadline: {} message(s), {}",
                started.elapsed().as_secs(),
                transcript["messages"].as_array().map_or(0, Vec::len),
                lab.diagnostic(&tail.summary(), DIAGNOSTIC_LIMIT)
            );
        }
        std::thread::sleep(delay.min(deadline - now));
        delay = (delay * 3 / 2).min(POLL_MAX);
    }
    drop(events_stream);
    let source = proposal_source(&transcript, model)?;
    fs::write(lab.file("proposal.rs"), format!("{source}\n"))?;
    fs::write(worktree.join(FILE), format!("{source}\n"))?;
    let patch = output(
        lab.cmd("git")
            .arg("-C")
            .arg(&worktree)
            .args(["diff", "--", FILE]),
    )?;
    fs::write(lab.file("change.patch"), format!("{patch}\n"))?;
    output(lab.cmd("git").arg("-C").arg(&worktree).args(["add", FILE]))?;
    let tree = output(lab.cmd("git").arg("-C").arg(&worktree).arg("write-tree"))?;
    ensure!(
        tree.len() == 40 && tree.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid tree"
    );
    fs::write(
        worktree.join(FILE),
        "compile_error!(\"unpinned worktree\");\n",
    )?;
    lab.write_json("a1", &json!({"path": FILE}))?;
    lab.write_json("a2", &json!({"patch": patch}))?;
    lab.write_json("a3", &json!({"package": "approved_tool_fixture"}))?;
    lab.write_json(
        "a4",
        &json!({"tree": tree, "branch": BRANCH, "repository": REMOTE, "message": "Correct addition"}),
    )?;
    Ok((project, item, tree))
}

pub(super) fn provider(
    lab: &Lab,
    live_model: &str,
) -> Result<(String, String, String, Option<ChildGuard>)> {
    if lab.execution == "scripted" {
        let original = lab
            .root
            .join("verification/legacy-rust/parity/slice-03-fixtures");
        let model_dir = lab.file("model");
        let tool_call = fs::read_to_string(original.join("x1_turn_tool_call.jsonl"))?;
        let final_text = fs::read_to_string(original.join("x2_turn_final_text.jsonl"))?;
        for index in 1..=4 {
            let id = format!("case_{index}");
            let args = fs::read_to_string(lab.file(&format!("a{index}")))?
                .trim_end()
                .to_owned();
            let mut lines = String::new();
            for line in tool_call.lines().filter(|line| !line.trim().is_empty()) {
                let mut value: Value = serde_json::from_str(line.trim())?;
                if index != 1 {
                    value["delayMs"] = json!(0);
                }
                let call = value
                    .pointer_mut("/response/chunks/1/choices/0/delta/tool_calls/0")
                    .context("missing scripted tool call slot")?;
                call["id"] = json!(id);
                call["function"] = json!({"name": TOOLS[index - 1], "arguments": args});
                lines.push_str(&serde_json::to_string(&value)?);
                lines.push('\n');
            }
            fs::write(model_dir.join(format!("x{index}.jsonl")), lines)?;
        }
        let mut text_lines = String::new();
        for line in final_text.lines().filter(|line| !line.trim().is_empty()) {
            let mut value: Value = serde_json::from_str(line.trim())?;
            value
                .as_object_mut()
                .context("final text fixture is not an object")?
                .remove("matchContains");
            text_lines.push_str(&serde_json::to_string(&value)?);
            text_lines.push('\n');
        }
        fs::write(model_dir.join("x5.jsonl"), text_lines)?;
        let log = fs::File::create(lab.file("model.log"))?;
        let mut cmd = Command::new(lab.bin.join("examples/serve"));
        cmd.arg(lab.dir.join("model"))
            .env_clear()
            .env("HOME", lab.file("home"))
            .env("PATH", "/usr/bin:/bin")
            .stdout(log.try_clone()?)
            .stderr(log);
        let guard = ChildGuard::spawn(&mut cmd)?;
        let mut url = None;
        for _ in 0..60 {
            if let Ok(text) = fs::read_to_string(lab.file("model.log")) {
                if let Some(line) = text.lines().find(|line| line.contains("listening on")) {
                    url = Some(
                        line.split_whitespace()
                            .nth(3)
                            .context("no provider field in listening line")?
                            .to_owned(),
                    );
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let url = url.context("scripted model server never announced listening")?;
        let prefix = "http://127.0.0.1:";
        ensure!(
            url.starts_with(prefix)
                && url.len() > prefix.len()
                && url[prefix.len()..].bytes().all(|b| b.is_ascii_digit()),
            "non-loopback provider"
        );
        return Ok((
            url,
            "loopback-replay".to_owned(),
            "Deterministic execution of the proposed edit on a local fixture only.".to_owned(),
            Some(guard),
        ));
    }
    let mut instructions = "You are working in a fresh local checkout. No actions have been performed. The numbered list below is a plan, NOT tool results. Your first response must call factory_read_file. At each step call exactly the first tool whose successful result is missing from the conversation. Use one native tool call per response, with the exact JSON arguments below, no optional arguments. Copy the patch verbatim through its closing brace without a trailing newline. Stop on error. Only after receiving the successful factory_publish result, summarize the commit. /no_think".to_owned();
    for index in 1..=4 {
        let args = fs::read_to_string(lab.file(&format!("a{index}")))?
            .trim_end()
            .to_owned();
        instructions.push_str(&format!("\n{index}. {} {args}", TOOLS[index - 1]));
    }
    instructions.push_str(
        "\nCopy the factory_publish message exactly as listed. Do not append a commit body, explanation, or newline. Put any summary in your final response only.",
    );
    Ok((
        "http://127.0.0.1:11001".to_owned(),
        live_model.to_owned(),
        instructions,
        None,
    ))
}
