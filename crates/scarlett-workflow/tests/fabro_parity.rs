//! Fabro's behavior, checked against results recorded from the real Fabro
//! binary (`vendor/petri/fabro/oracle`, made at the commit each file names).

#[allow(dead_code)]
mod support;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use scarlett_workflow::store::MemoryRunStore;
use scarlett_workflow::{
    Ask, Check, Controls, InterviewReply, InterviewRequest, Interviewer, NoFiles, Reply, Report,
    StepError, Worker, Workflow, Workflows,
};
use serde_json::{Map, Value, json};
use support::path;
use tokio_util::sync::CancellationToken;

/// Does what each step's script says, one entry per call.
struct Scripted {
    steps: BTreeMap<String, Value>,
    calls: Mutex<HashMap<String, usize>>,
}

impl Scripted {
    fn new(steps: &Value) -> Arc<Self> {
        let steps = steps.as_object().cloned().unwrap_or_default();
        Arc::new(Self {
            steps: steps.into_iter().collect(),
            calls: Mutex::default(),
        })
    }

    fn next(&self, step: &str) -> Value {
        let mut calls = self.calls.lock().expect("no test panicked");
        let call = calls.entry(step.to_owned()).or_default();
        let script = self.steps.get(step).cloned().unwrap_or_default();
        let script = match script["calls"].as_array() {
            Some(each) => each[(*call).min(each.len() - 1)].clone(),
            None => script,
        };
        *call += 1;
        script
    }
}

#[async_trait]
impl Worker for Scripted {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        let script = self.next(&ask.node);
        let routes = ["preferred_label", "suggested_next_ids"];
        if let Some(class) = script["failure_class"].as_str()
            && routes.iter().all(|field| script[*field].is_null())
        {
            return Err(StepError::failed(class, "flaky"));
        }
        let fields = [
            ("outcome", "outcome"),
            ("failure_reason", "failure_reason"),
            ("preferred_label", "preferred_next_label"),
            ("suggested_next_ids", "suggested_next_ids"),
            ("context_updates", "context_updates"),
        ];
        let reply: Map<String, Value> = fields
            .iter()
            .filter(|(field, _)| !script[*field].is_null())
            .map(|(field, name)| ((*name).to_owned(), script[*field].clone()))
            .collect();
        let text = if reply.is_empty() {
            "done".to_owned()
        } else {
            Value::Object(reply).to_string()
        };
        Ok(Reply {
            text,
            files: Vec::new(),
        })
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        unreachable!("no case runs a check")
    }
}

#[async_trait]
impl Interviewer for Scripted {
    async fn reply(&self, request: InterviewRequest, _: CancellationToken) -> InterviewReply {
        let script = self.next(&request.node);
        match script["preferred_label"].as_str() {
            Some(label) => {
                let answer = steps::Answer::choice(label);
                InterviewReply::Answered(answer.for_question(&request.question.id))
            }
            None => InterviewReply::Cancelled,
        }
    }
}

/// What Scarlett did, in the shape Fabro's result was recorded in.
async fn result(text: &str, scripts: &Value) -> Value {
    let workflow = Workflow::read("case.fabro", text, &NoFiles, &[])
        .unwrap_or_else(|errors| panic!("{errors:?}\n{text}"));
    let worker = Scripted::new(scripts);
    let workflows = Workflows {
        store: Arc::new(MemoryRunStore::new()),
        worker: worker.clone(),
        people: worker,
    };
    workflows
        .run("case", &workflow, &Controls::default())
        .await
        .expect("the run ends");
    let run = workflows.inspect("case").await.expect("the run replays");
    let root: Vec<_> = run
        .executions
        .iter()
        .filter(|execution| execution.invocation == run.root.invocation)
        .collect();
    let engine = root.last().and_then(|last| last.engine.as_ref());
    let context: Map<String, Value> = engine
        .expect("the run started")
        .context
        .kv
        .iter()
        // What the steps note down themselves. Fabro's recorder drops the
        // same kind of keys.
        .filter(|(key, _)| {
            let own = ["failure_class", "last_response", "last_stage"];
            !own.contains(&key.as_str())
                && !["parallel.", "response.", "human.gate.", "internal."]
                    .iter()
                    .any(|prefix| key.starts_with(prefix))
        })
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect();
    let steps: Vec<_> = path(&run)
        .into_iter()
        .map(|(node, outcome)| json!({ "node": node, "outcome": outcome }))
        .collect();
    json!({
        "status": run.status,
        "path": steps,
        "context": context,
        "executions": root.len(),
    })
}

fn oracle(folder: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/petri/fabro/oracle")
        .join(folder)
}

fn json_file(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[tokio::test(start_paused = true)]
async fn every_recorded_fabro_run_goes_the_same_way() {
    let mut files: Vec<_> = std::fs::read_dir(oracle("cases"))
        .expect("the cases are in the repository")
        .map(|entry| entry.expect("a readable folder").file_name())
        .collect();
    files.sort();
    assert_eq!(files.len(), 24, "a case is missing");
    let mut differences = Vec::new();
    for file in files {
        let case = json_file(&oracle("cases").join(&file));
        let recorded = json_file(&oracle("expected").join(&file));
        // Three cases record where Petri differs from Fabro on purpose. Each
        // file says why.
        let expected = if case["departure"].is_null() {
            &recorded["fabro"]
        } else {
            &recorded["petri"]
        };
        let text = case["workflow"].as_str().expect("a workflow");
        let actual = result(text, &case["scripts"]).await;
        if &actual != expected {
            differences.push(format!("{file:?}\n  Fabro {expected}\n  here  {actual}"));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

/// Fabro's order after the last retry: accept a partial result, then try the
/// explicit paths, and only then promote. From Petri's `exhaustion.rs`, which
/// took these from Fabro's source.
#[tokio::test(start_paused = true)]
async fn the_last_retry_is_settled_in_fabros_order() {
    let flaky = |more: Value| {
        let mut script = json!({ "outcome": "failed", "failure_class": "retry_requested" });
        let fields = script.as_object_mut().expect("an object");
        fields.extend(more.as_object().cloned().unwrap_or_default());
        json!({ "a": script })
    };
    let recover = "recover [prompt=x]; b [prompt=x]; start -> a;
        a -> recover [condition=\"outcome=failed\"]; a -> b; recover -> exit; b -> exit";
    let promoted = "b [prompt=x]; start -> a;
        a -> b [condition=\"outcome=succeeded\"]; a -> exit; b -> exit";
    let labels = "fix [prompt=x]; b [prompt=x]; start -> a;
        a -> fix [label=\"[F] Fix\"]; a -> b; fix -> exit; b -> exit";
    let targets = "b [prompt=x]; c [prompt=x]; start -> a; a -> b; a -> c; b -> exit; c -> exit";
    let in_time = json!({ "a": { "calls": [
        { "outcome": "failed", "failure_class": "retry_requested" },
        { "outcome": "succeeded" },
    ] } });
    let ordinary = json!({ "a": { "outcome": "failed", "failure_reason": "boom" } });
    let succeed = "max_retries=1, on_failure=succeed";
    let exhausted = "max_retries=1, on_failure=route, on_retries_exhausted=succeed";
    let partial = "max_retries=1, allow_partial=true";
    for (settings, body, script, outcome, then) in [
        (succeed, recover, flaky(json!({})), "failed", "recover"),
        (succeed, promoted, flaky(json!({})), "succeeded", "b"),
        (exhausted, promoted, flaky(json!({})), "succeeded", "b"),
        (exhausted, promoted, ordinary, "failed", "exit"),
        (
            partial,
            recover,
            flaky(json!({})),
            "partially_succeeded",
            "b",
        ),
        (succeed, recover, in_time, "succeeded", "b"),
        (
            succeed,
            labels,
            json!({ "a": { "outcome": "failed", "preferred_label": "[F] Fix" } }),
            "failed",
            "fix",
        ),
        (
            succeed,
            targets,
            json!({ "a": { "outcome": "failed", "suggested_next_ids": ["c"] } }),
            "failed",
            "c",
        ),
    ] {
        let text = format!(
            "digraph T {{ start [shape=Mdiamond]; exit [shape=Msquare]; a [prompt=x, {settings}]; {body} }}"
        );
        let actual = result(&text, &script).await;
        assert_eq!(actual["status"], "success", "{text}\n{actual}");
        assert_eq!(actual["path"][1]["outcome"], outcome, "{text}\n{actual}");
        assert_eq!(actual["path"][2]["node"], then, "{text}\n{actual}");
    }
}

/// A question nobody answers in time fails, and `on_failure=succeed` settles
/// it the same way.
#[tokio::test(start_paused = true)]
async fn an_expired_question_takes_its_failure_path_first() {
    for (failed_edge, then, outcome) in [
        (
            "gate -> recover [condition=\"outcome=failed\"];",
            "recover",
            "failed",
        ),
        ("", "go", "succeeded"),
    ] {
        let recover = if failed_edge.is_empty() {
            ""
        } else {
            "recover [prompt=x]; recover -> exit;"
        };
        let text = format!(
            "digraph T {{ start [shape=Mdiamond]; exit [shape=Msquare];
             gate [shape=hexagon, label=\"Continue?\", timeout=\"5s\", max_retries=0, on_failure=succeed];
             go [prompt=x]; {recover} start -> gate; {failed_edge}
             gate -> go [label=\"[Y] Continue\"]; go -> exit }}"
        );
        let workflow = Workflow::read("gate.dot", &text, &NoFiles, &[]).expect("runnable");
        let workflows = Workflows {
            store: Arc::new(MemoryRunStore::new()),
            worker: Scripted::new(&json!({})),
            people: Arc::new(support::Person(None)),
        };
        workflows
            .run("gate", &workflow, &Controls::default())
            .await
            .expect("the run ends");
        let run = workflows.inspect("gate").await.expect("the run replays");
        let steps = path(&run);
        assert_eq!(steps[1], ("gate".into(), outcome.into()), "{steps:?}");
        assert_eq!(steps[2].0, then, "{steps:?}");
    }
}

/// Reads every workflow in Fabro's repository. Each must be accepted and
/// follow through to an end, or be refused with a reason.
#[tokio::test(start_paused = true)]
#[ignore = "needs a checkout of fabro-sh/fabro, named by FABRO_CHECKOUT"]
async fn every_workflow_in_fabros_repository_is_read_or_refused_with_a_reason() {
    let root = PathBuf::from(std::env::var_os("FABRO_CHECKOUT").expect("FABRO_CHECKOUT is set"));
    let files = scarlett_workflow::DirFiles { root: root.clone() };
    let mut folders = vec![root.clone()];
    let mut reasons = BTreeMap::<String, Vec<String>>::new();
    let mut ran = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)
            .expect("a readable folder")
            .flatten()
        {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
                continue;
            }
            let workflow = path.extension().is_some_and(|e| e == "fabro" || e == "dot");
            let Some(text) = workflow
                .then(|| std::fs::read_to_string(&path).ok())
                .flatten()
            else {
                continue;
            };
            let name = path.strip_prefix(&root).expect("inside the root");
            let name = name.to_str().expect("a plain name");
            match Workflow::read(name, &text, &files, &[]) {
                Ok(workflow) => {
                    let done = workflow.dry_run().await.expect("the dry run ends");
                    println!(
                        "ran      {name}: {} in {} steps",
                        done.status,
                        done.steps.len()
                    );
                    ran += 1;
                }
                Err(why) => {
                    assert!(why.iter().all(|reason| !reason.trim().is_empty()), "{name}");
                    reasons.insert(name.to_owned(), why);
                }
            }
        }
    }
    for (name, why) in &reasons {
        println!("refused  {name}: {}", why.join(" | "));
    }
    println!("{ran} ran, {} refused", reasons.len());
    assert!(ran + reasons.len() > 100, "the checkout is incomplete");
}
