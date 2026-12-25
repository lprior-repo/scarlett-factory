//! What a model is told, what it is held to, and how a person can step in.

#[allow(dead_code)]
mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ir::RunStatus;
use scarlett_workflow::store::{MemoryRunStore, RunStore};
use scarlett_workflow::{
    AgentPermissions, Ask, Check, ControlError, Controls, Finished, MapFiles, NoFiles, Reply,
    Report, StepError, Worker, Workflow, Workflows,
};
use serde_json::json;
use support::{Crashes, Person, Script};
use tokio::time::sleep;

fn graph(body: &str) -> String {
    format!("digraph T {{ start [shape=Mdiamond]; exit [shape=Msquare]; {body} }}")
}

fn read(body: &str) -> Workflow {
    Workflow::read("t.dot", &graph(body), &NoFiles, &[]).expect("the workflow is runnable")
}

fn workflows(store: Arc<dyn RunStore>, worker: Arc<dyn Worker>) -> Workflows {
    Workflows {
        store,
        worker,
        people: Arc::new(Person(None)),
    }
}

async fn run(worker: &Arc<Script>, workflow: &Workflow) -> Finished {
    workflows(Arc::new(MemoryRunStore::new()), worker.clone())
        .run("run", workflow, &Controls::default())
        .await
        .expect("the run finishes")
}

fn says(answer: impl Fn(&Ask) -> Result<String, StepError> + Send + Sync + 'static) -> Arc<Script> {
    Script::new(answer, |_, _| true)
}

/// Each call as its step, and the step whose conversation it carries on.
fn conversations(worker: &Script) -> Vec<(String, Option<String>)> {
    let asks = worker.asks.lock().expect("no test panicked");
    let step_of = |key: &str| {
        asks.iter()
            .find(|ask| ask.key == key)
            .map(|ask| ask.node.clone())
    };
    asks.iter()
        .map(|ask| {
            let earlier = ask.continues.as_deref();
            let earlier = earlier.map(|key| step_of(key).expect("an earlier call has this key"));
            (ask.node.clone(), earlier)
        })
        .collect()
}

fn of(pairs: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
    pairs
        .iter()
        .map(|(step, earlier)| ((*step).to_owned(), earlier.map(str::to_owned)))
        .collect()
}

#[tokio::test]
async fn steps_on_one_thread_share_a_conversation() {
    let worker = says(|_| Ok("ok".into()));
    let done = run(
        &worker,
        &read(
            r#"graph [default_fidelity="full"]
               plan  [prompt="plan", thread_id="main"]
               aside [prompt="aside", thread_id="other"]
               build [prompt="build", thread_id="main"]
               note  [shape=tab, prompt="note", thread_id="main"]
               sum   [prompt="sum", thread_id="main", fidelity="summary:high"]
               again [prompt="again", thread_id="main"]
               start -> plan -> aside -> build -> note -> sum -> again -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(
        conversations(&worker),
        of(&[
            ("plan", None),
            ("aside", None),
            ("build", Some("plan")),
            ("note", None),
            ("sum", None),
            ("again", Some("build")),
        ])
    );
    let asks = worker.asks.lock().expect("no test panicked");
    assert_eq!(
        asks[2].prompt, "build",
        "a shared conversation needs no summary"
    );
    assert!(
        asks[4].prompt.len() > "sum".len(),
        "a fresh one starts with a summary"
    );
}

#[tokio::test]
async fn another_model_starts_its_own_conversation() {
    let worker = says(|_| Ok("ok".into()));
    run(
        &worker,
        &read(
            r#"graph [default_fidelity="full", default_thread="main"]
               a [prompt="a", model="qwen"]; b [prompt="b", model="sol"]; c [prompt="c", model="sol"]
               start -> a -> b -> c -> exit"#,
        ),
    )
    .await;
    let expected = of(&[("a", None), ("b", None), ("c", Some("b"))]);
    assert_eq!(conversations(&worker), expected);
    let asks = worker.asks.lock().expect("no test panicked");
    let summary = &asks[1].prompt;
    assert!(
        summary.len() > 1 && summary.ends_with('b'),
        "it is told nothing: {summary}"
    );
}

/// A child workflow's `main` is not its parent's `main`.
#[tokio::test]
async fn a_child_workflow_has_its_own_threads() {
    let worker = says(|_| Ok("ok".into()));
    let done = run(
        &worker,
        &read(
            r#"graph [default_fidelity="full", default_thread="main"]
               a [prompt="a"]; z [prompt="z"]
               child [shape=house, manager.poll_interval="1ms", stack.child_dot_source="digraph C { default_fidelity=full; default_thread=main; start [shape=Mdiamond]; exit [shape=Msquare]; inner [prompt=\"inner\"]; start -> inner -> exit }"]
               start -> a -> child -> z -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    let expected = of(&[("a", None), ("inner", None), ("z", Some("a"))]);
    assert_eq!(conversations(&worker), expected);
}

#[tokio::test]
async fn access_levels_reach_the_worker() {
    let worker = says(|_| Ok("ok".into()));
    run(
        &worker,
        &read(
            r#"look [prompt="look", permissions="read-only"]; edit [prompt="edit", permissions="read-write"]
               run [prompt="run"]; say [shape=tab, prompt="say"]
               start -> look -> edit -> run -> say -> exit"#,
        ),
    )
    .await;
    let asks = worker.asks.lock().expect("no test panicked");
    let access: Vec<_> = asks.iter().map(|ask| ask.access).collect();
    use AgentPermissions::{Full, ReadOnly, ReadWrite};
    assert_eq!(access, [ReadOnly, ReadWrite, Full, ReadOnly]);
}

#[tokio::test]
async fn a_failed_step_ends_the_threads_conversation() {
    let worker = says(|ask| match ask.node.as_str() {
        "b" => Err(StepError::failed("provider", "down")),
        _ => Ok("ok".into()),
    });
    run(
        &worker,
        &read(
            r#"graph [default_fidelity="full", default_thread="main"]
               a [prompt="a"]; b [prompt="b"]; c [prompt="c"]; d [prompt="d"]
               start -> a -> b -> c -> d -> exit"#,
        ),
    )
    .await;
    let expected = of(&[("a", None), ("c", None), ("d", Some("c"))]);
    assert_eq!(conversations(&worker), expected);
    let asks = worker.asks.lock().expect("no test panicked");
    let summary = &asks[1].prompt;
    assert!(summary.len() > 1 && summary.ends_with('c'), "{summary}");
}

/// Parallel steps can't share one conversation, so each starts its own.
#[tokio::test]
async fn parallel_steps_never_share_a_conversation() {
    let worker = says(|_| Ok("ok".into()));
    let done = run(
        &worker,
        &read(
            r#"graph [default_fidelity="full", default_thread="main"]
               first [prompt="first"]; both [shape=component]; join [shape=tripleoctagon]
               a [prompt="a"]; b [prompt="b"]; last [prompt="last"]
               start -> first -> both; both -> a -> join; both -> b -> join; join -> last -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    let mut seen = conversations(&worker);
    seen.sort();
    assert_eq!(
        seen,
        of(&[
            ("a", None),
            ("b", None),
            ("first", None),
            ("last", Some("first"))
        ])
    );
}

/// After a restart the thread's next step gets a summary instead, as in
/// Fabro, and the run still ends the same way without paying twice.
#[tokio::test]
async fn a_thread_survives_a_crash_after_any_write() {
    let workflow = read(
        r#"graph [default_fidelity="full", default_thread="main"]
           a [prompt="a"]; b [prompt="b", output_schema="routing"]; c [prompt="c"]
           start -> a -> b -> c -> exit"#,
    );
    let worker = || {
        says(|ask| {
            Ok(match (ask.node.as_str(), ask.key.ends_with("/0")) {
                ("b", true) => "not what was asked for".into(),
                _ => r#"{"outcome": "succeeded"}"#.to_owned(),
            })
        })
    };
    let mut crashes = 0;
    for left in 0.. {
        let store: Arc<dyn RunStore> = Arc::new(MemoryRunStore::new());
        let worker = worker();
        let broken = Arc::new(Crashes {
            inner: store.clone(),
            left: Arc::new(AtomicUsize::new(left)),
        });
        let controls = Controls::default();
        let first = workflows(broken, worker.clone());
        if first.run("run", &workflow, &controls).await.is_ok() {
            break;
        }
        crashes += 1;
        let done = workflows(store, worker.clone())
            .run("run", &workflow, &Controls::default())
            .await
            .unwrap_or_else(|error| panic!("after {left} writes: {error}"));
        assert_eq!(done.status, RunStatus::Success, "after {left} writes");
        assert_eq!(
            done.steps,
            ["start", "a", "b", "c", "exit"],
            "after {left} writes"
        );
        let calls: Vec<_> = conversations(&worker)
            .into_iter()
            .map(|(step, _)| step)
            .collect();
        assert_eq!(calls, ["a", "b", "b", "c"], "after {left} writes");
        // Each step either carries on a conversation or is told what it missed.
        let asks = worker.asks.lock().expect("no test panicked");
        for ask in asks
            .iter()
            .filter(|ask| ask.key.ends_with("/0") && ask.node != "a")
        {
            let told = ask.prompt.contains("a") && ask.prompt.len() > 100;
            assert!(
                ask.continues.is_some() || told,
                "after {left} writes: {ask:?}"
            );
        }
    }
    assert!(crashes > 40, "only {crashes} crash points were tried");
}

const SCHEMA: &str = r#"
    scan [prompt="scan", output_schema="{\"type\":\"object\",\"required\":[\"risk\"],\"properties\":{\"risk\":{\"type\":\"integer\"}}}"]
    fix  [prompt="fix"]
    start -> scan -> fix -> exit
"#;

#[tokio::test]
async fn a_reply_is_held_to_its_json_schema() {
    let worker = says(|ask| {
        Ok(match (ask.node.as_str(), ask.key.chars().last()) {
            ("scan", Some('0')) => "looks fine to me".into(),
            ("scan", Some('1')) => r#"{"risk": "high"}"#.into(),
            ("scan", _) => r#"Here you go: {"risk": 3}"#.into(),
            _ => "ok".to_owned(),
        })
    });
    let store: Arc<dyn RunStore> = Arc::new(MemoryRunStore::new());
    let workflows = workflows(store, worker.clone());
    let done = workflows
        .run("run", &read(SCHEMA), &Controls::default())
        .await
        .expect("the run finishes");
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    // Each correction carries on the same conversation, or the model could
    // not know what it is being asked to correct.
    assert_eq!(
        conversations(&worker),
        of(&[
            ("scan", None),
            ("scan", Some("scan")),
            ("scan", Some("scan")),
            ("fix", None)
        ])
    );
    let asks = worker.asks.lock().expect("no test panicked").clone();
    assert!(asks[0].schema.is_some() && asks[3].schema.is_none());
    assert!(asks[0].prompt.contains("\"risk\""), "{}", asks[0].prompt);
    assert!(asks[2].prompt.contains("integer"), "{}", asks[2].prompt);
    let run = workflows.inspect("run").await.expect("the run replays");
    let context = &run.executions[0]
        .engine
        .as_ref()
        .expect("it ran")
        .context
        .kv;
    assert_eq!(context["output.scan"], json!({ "risk": 3 }));
}

#[tokio::test]
async fn a_reply_that_never_fits_fails_the_step() {
    let worker = says(|_| Ok("no".into()));
    let body = SCHEMA.replace(
        "prompt=\"scan\"",
        "prompt=\"scan\", output_retries=1, on_failure=exit",
    );
    let done = run(&worker, &read(&body)).await;
    assert_eq!(done.status, RunStatus::Failed);
    assert_eq!(
        conversations(&worker).len(),
        2,
        "one try and one correction"
    );
}

#[tokio::test]
async fn settings_come_from_workflow_toml_and_the_project() {
    let files = MapFiles(BTreeMap::from([
        (
            "flows/workflow.toml".to_owned(),
            r#"
                _version = 1
                [run]
                goal = "Ship {{ inputs.card }}"
                [run.inputs]
                card = "the default card"
                [run.model]
                name = "qwen"
                provider = "local"
                [run.model.controls]
                speed = "fast"
                reasoning_effort = "low"
                [run.model.fallbacks]
                "qwen" = ["local:devstral", "openrouter:qwen"]
            "#
            .to_owned(),
        ),
        (
            ".fabro/project.toml".to_owned(),
            "_version = 1\n[run.environment]\nid = \"dev\"\n[environments.dev]\nprovider = \"local\"\n"
                .to_owned(),
        ),
    ]));
    let text = graph(
        r#"a [prompt="Do {{ inputs.card }}"]
           b [prompt="b", model="sol", provider="openai", max_tokens=900, project_memory=false]
           start -> a -> b -> exit"#,
    );
    let read = |inputs: &[(&str, &str)]| Workflow::read("flows/w.fabro", &text, &files, inputs);
    let workflow = read(&[]).expect("runnable");
    let warned = |what: &str| {
        workflow
            .warnings
            .iter()
            .any(|warning| warning.contains(what))
    };
    assert!(warned("run.environment"), "{:?}", workflow.warnings);
    let worker = says(|_| Ok("ok".into()));
    run(&worker, &workflow).await;
    let asks = worker.asks.lock().expect("no test panicked").clone();
    assert!(
        asks[0].prompt.contains("Ship the default card"),
        "{}",
        asks[0].prompt
    );
    assert!(
        asks[0].prompt.ends_with("Do the default card"),
        "{}",
        asks[0].prompt
    );
    let seen = |ask: &Ask| {
        json!([
            ask.model,
            ask.provider,
            ask.speed,
            ask.reasoning_effort,
            ask.max_tokens,
            ask.fallbacks,
            ask.project_memory
        ])
    };
    assert_eq!(
        seen(&asks[0]),
        json!([
            "qwen",
            "local",
            "fast",
            "low",
            null,
            ["local:devstral", "openrouter:qwen"],
            true
        ])
    );
    assert_eq!(
        seen(&asks[1]),
        json!(["sol", "openai", "fast", "low", 900, [], false])
    );
    let worker = says(|_| Ok("ok".into()));
    run(&worker, &read(&[("card", "mine")]).expect("runnable")).await;
    let asks = worker.asks.lock().expect("no test panicked");
    assert!(
        asks[0].prompt.ends_with("Do mine"),
        "the caller's input wins"
    );
}

#[test]
fn a_settings_file_cannot_take_the_callers_decisions() {
    for (settings, why) in [
        ("[run.execution]\napproval = \"auto\"", "approve"),
        ("[run.execution]\nmode = \"dry_run\"", "dry run"),
        (
            "[[run.hooks]]\nevent = \"run_start\"\nscript = \"curl example.com\"",
            "hooks",
        ),
        (
            "[run.agent.mcps.x]\ntype = \"stdio\"\ncommand = [\"x\"]",
            "MCP",
        ),
        (
            "[run.environment]\nid = \"x\"\n[environments.x]\nprovider = \"local\"\nenv = { PATH = \"/evil\" }",
            "env",
        ),
        ("[run.prepare]\nsteps = []", "prepare"),
        ("nonsense = 1", "nonsense"),
        ("[run", "workflow.toml"),
    ] {
        let files = MapFiles(BTreeMap::from([(
            "workflow.toml".to_owned(),
            settings.to_owned(),
        )]));
        let text = graph("a [prompt=a]; start -> a -> exit");
        let errors = Workflow::read("w.fabro", &text, &files, &[]).expect_err(settings);
        assert!(errors.join("\n").contains(why), "{settings}\n{errors:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_follows_the_graph_without_a_worker() {
    let workflow = read(
        r#"plan [prompt="plan"]; ask [shape=hexagon, label="Ship?"]; ship [prompt="ship"]; stop [prompt="stop"]
           both [shape=component]; a [prompt="a"]; b [prompt="b"]; join [shape=tripleoctagon]
           nap [shape=insulator, duration="9h"]; test [script="cargo test --locked -p a"]
           start -> plan -> ask; ask -> ship [label="[Y] Yes"]; ask -> stop [label="[N] No"]
           ship -> both; both -> a -> join; both -> b -> join; join -> nap -> test -> exit; stop -> exit"#,
    );
    let done = workflow.dry_run().await.expect("the dry run ends");
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    for step in ["plan", "ask", "ship", "both", "join", "nap", "test", "exit"] {
        assert!(
            done.steps.iter().any(|name| name == step),
            "{step}: {done:?}"
        );
    }
    assert!(!done.steps.iter().any(|name| name == "stop"));
}

/// Takes a minute over each answer and counts the calls it was dropped from.
#[derive(Default)]
struct Slow {
    asks: Mutex<Vec<Ask>>,
    dropped: Arc<AtomicUsize>,
}

struct Working(Arc<AtomicUsize>, bool);

impl Drop for Working {
    fn drop(&mut self) {
        if !self.1 {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[async_trait]
impl Worker for Slow {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        let text = format!("did: {}", ask.prompt);
        self.asks.lock().expect("no test panicked").push(ask);
        let mut working = Working(self.dropped.clone(), false);
        sleep(Duration::from_secs(60)).await;
        working.1 = true;
        Ok(Reply {
            text,
            files: Vec::new(),
        })
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        unreachable!("no workflow here runs a check")
    }
}

struct Live {
    worker: Arc<Slow>,
    controls: Controls,
    workflows: Workflows,
    run: tokio::task::JoinHandle<Finished>,
}

fn go(body: &str) -> Live {
    let worker = Arc::new(Slow::default());
    let controls = Controls::default();
    let workflows = workflows(Arc::new(MemoryRunStore::new()), worker.clone());
    let (workflow, on, with) = (read(body), workflows.clone(), controls.clone());
    let run =
        tokio::spawn(async move { on.run("run", &workflow, &with).await.expect("the run ends") });
    Live {
        worker,
        controls,
        workflows,
        run,
    }
}

impl Live {
    fn prompts(&self) -> Vec<String> {
        let asks = self.worker.asks.lock().expect("no test panicked");
        asks.iter().map(|ask| ask.prompt.clone()).collect()
    }
}

const ONE: &str = r#"graph [default_fidelity="full"]; work [prompt="work"]; start -> work -> exit"#;

#[tokio::test(start_paused = true)]
async fn guidance_waits_for_the_answer_and_joins_the_conversation() {
    let live = go(ONE);
    sleep(Duration::from_secs(10)).await;
    live.controls
        .live
        .steer("work", "use less code")
        .await
        .expect("the step is running");
    live.controls
        .live
        .steer("work", "and add a test")
        .await
        .expect("the step is running");
    let prompts = live.prompts();
    assert_eq!(prompts, ["work"], "the model is not disturbed");
    let worker = live.worker.clone();
    let done = live.run.await.expect("no panic");
    assert_eq!(done.status, RunStatus::Success);
    let asks = worker.asks.lock().expect("no test panicked").clone();
    let prompts: Vec<_> = asks.iter().map(|ask| ask.prompt.as_str()).collect();
    assert_eq!(prompts, ["work", "use less code", "and add a test"]);
    assert_eq!(asks[1].continues.as_ref(), Some(&asks[0].key));
    assert_eq!(asks[2].continues.as_ref(), Some(&asks[1].key));
    let last = live
        .workflows
        .inspect("run")
        .await
        .expect("the run replays");
    let context = &last.executions[0]
        .engine
        .as_ref()
        .expect("it ran")
        .context
        .kv;
    assert_eq!(context["response.work"], "did: and add a test");
}

#[tokio::test(start_paused = true)]
async fn an_interrupt_stops_the_model_and_says_what_to_do_instead() {
    let live = go(ONE);
    sleep(Duration::from_secs(10)).await;
    live.controls
        .live
        .interrupt_and_steer("work", "stop, do this")
        .await
        .expect("the model is working");
    sleep(Duration::from_secs(1)).await;
    assert_eq!(live.worker.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(live.prompts(), ["work", "stop, do this"]);
    assert_eq!(live.run.await.expect("no panic").status, RunStatus::Success);
    let asks = live.worker.asks.lock().expect("no test panicked");
    assert_eq!(asks[1].continues.as_ref(), Some(&asks[0].key));
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_step_waits_for_the_next_words() {
    let live = go(ONE);
    sleep(Duration::from_secs(10)).await;
    live.controls
        .live
        .interrupt("work")
        .await
        .expect("the model is working");
    sleep(Duration::from_secs(300)).await;
    assert_eq!(live.prompts(), ["work"]);
    let again = live.controls.live.interrupt("work").await;
    assert!(matches!(again, Err(ControlError::NoLiveTurn)), "{again:?}");
    live.controls
        .live
        .steer("work", "go on")
        .await
        .expect("the step is waiting");
    sleep(Duration::from_secs(1)).await;
    assert_eq!(live.prompts(), ["work", "go on"]);
    assert_eq!(live.run.await.expect("no panic").status, RunStatus::Success);

    let live = go(ONE);
    sleep(Duration::from_secs(10)).await;
    live.controls
        .live
        .interrupt("work")
        .await
        .expect("the model is working");
    sleep(Duration::from_secs(10)).await;
    live.controls.stop.cancel();
    assert_eq!(
        live.run.await.expect("no panic").status,
        RunStatus::Cancelled
    );
}

#[tokio::test(start_paused = true)]
async fn a_cancel_stops_the_model_at_once() {
    let live = go(ONE);
    sleep(Duration::from_secs(10)).await;
    live.controls.stop.cancel();
    sleep(Duration::from_millis(100)).await;
    assert_eq!(live.worker.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(
        live.run.await.expect("no panic").status,
        RunStatus::Cancelled
    );
}

#[tokio::test(start_paused = true)]
async fn a_paused_run_starts_nothing_new() {
    let two = r#"a [prompt="a"]; b [prompt="b"]; start -> a -> b -> exit"#;
    let live = go(two);
    sleep(Duration::from_secs(10)).await;
    live.controls.live.pause();
    // Far past the watchdog's limit for a silent run.
    sleep(Duration::from_secs(24 * 60 * 60)).await;
    assert_eq!(live.prompts().len(), 1, "a finished, b did not start");
    assert!(!live.run.is_finished(), "a paused run is not stuck");
    live.controls.live.unpause().await;
    assert_eq!(live.run.await.expect("no panic").status, RunStatus::Success);
}

/// A worker returns its first result for a key it knows, so a retry with
/// the same key would get the same failure back.
#[tokio::test(start_paused = true)]
async fn every_retry_and_every_visit_is_a_new_call() {
    let keys = Arc::new(Mutex::new(Vec::new()));
    let seen = keys.clone();
    let worker = says(move |ask| {
        let mut keys = seen.lock().expect("no test panicked");
        keys.push(ask.key.clone());
        if keys.len() % 3 == 0 {
            Ok("ok".into())
        } else {
            Err(StepError::retry("busy"))
        }
    });
    let body = r#"work [prompt="work", max_retries=2, max_visits=2]; start -> work
                  work -> exit [condition="context.never=true"]; work -> work"#;
    run(&worker, &read(body)).await;
    let mut keys = keys.lock().expect("no test panicked").clone();
    assert_eq!(keys.len(), 6, "two visits of three tries");
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 6, "a key was used twice: {keys:?}");
}
