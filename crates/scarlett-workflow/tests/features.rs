//! Every kind of step and setting a workflow file can declare, each run
//! through the real reader, engine and store.

#[allow(dead_code)]
mod support;

use std::collections::BTreeMap;
use std::future::pending;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ir::RunStatus;
use scarlett_workflow::store::{MemoryRunStore, RunStore};
use scarlett_workflow::{
    AgentPermissions, Ask, Check, Controls, Finished, InterviewReply, InterviewRequest,
    Interviewer, MapFiles, NoFiles, Reply, Report, StepError, Worker, Workflow, Workflows,
};
use support::{Crashes, Person, Script};
use tokio_util::sync::CancellationToken;

fn graph(body: &str) -> String {
    format!("digraph T {{ start [shape=Mdiamond]; exit [shape=Msquare]; {body} }}")
}

fn read(body: &str) -> Workflow {
    Workflow::read("t.dot", &graph(body), &NoFiles, &[]).expect("the workflow is runnable")
}

fn workflows(worker: Arc<dyn Worker>) -> Workflows {
    Workflows {
        store: Arc::new(MemoryRunStore::new()),
        worker,
        people: Arc::new(Person(None)),
    }
}

async fn run(worker: &Arc<Script>, workflow: &Workflow) -> Finished {
    workflows(worker.clone())
        .run("run", workflow, &Controls::default())
        .await
        .expect("the run finishes")
}

/// Answers each step from a table. A step that is not in it says "ok".
fn answers(table: &'static [(&'static str, &'static str)]) -> Arc<Script> {
    Script::new(
        |ask| {
            let found = table.iter().find(|(node, _)| *node == ask.node);
            Ok(found.map_or("ok", |(_, text)| text).to_owned())
        },
        |_, _| true,
    )
}

fn asked(worker: &Script) -> Vec<String> {
    let asks = worker.asks.lock().expect("no test panicked");
    asks.iter().map(|ask| ask.node.clone()).collect()
}

fn prompt_of(worker: &Script, node: &str) -> String {
    let asks = worker.asks.lock().expect("no test panicked");
    let ask = asks.iter().rfind(|ask| ask.node == node);
    ask.expect("the step was asked").prompt.clone()
}

#[tokio::test]
async fn prompts_imports_and_child_workflows_come_from_files() {
    let files = MapFiles(BTreeMap::from(
        [
            ("flows/prompts/plan.md", "Plan {{ inputs.card }}.{% include \"rules.md\" %}"),
            ("flows/prompts/rules.md", " Keep it small."),
            (
                "flows/review.dot",
                "digraph R { start [shape=Mdiamond]; exit [shape=Msquare]; read [prompt=\"look\"]; start -> read -> exit }",
            ),
            (
                "flows/child.dot",
                "digraph C { start [shape=Mdiamond]; exit [shape=Msquare]; inner [prompt=\"inner\"]; start -> inner -> exit }",
            ),
        ]
        .map(|(path, text)| (path.to_owned(), text.to_owned())),
    ));
    let text = graph(
        r#"plan [prompt="@prompts/plan.md"]
           review [import="review.dot"]
           child [shape=house, stack.child_workflow="child.dot", manager.poll_interval="1ms"]
           start -> plan -> review -> child -> exit"#,
    );
    let inputs = [("card", "the retry limit")];
    let workflow =
        Workflow::read("flows/main.dot", &text, &files, &inputs).expect("the workflow is runnable");
    let worker = answers(&[]);
    let done = run(&worker, &workflow).await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(asked(&worker), ["plan", "review.read", "inner"]);
    let plan = prompt_of(&worker, "plan");
    assert!(
        plan.ends_with("Plan the retry limit. Keep it small."),
        "{plan}"
    );
}

const EACH: &str = r#"
    list  [prompt="list", output_schema="routing"]
    each  [shape=component, for_each="context.files", max_parallel=2]
    check [shape=tab, prompt="Check one file"]
    join  [shape=tripleoctagon, prompt="Sum up"]
    start -> list -> each -> check -> join -> exit
"#;

#[tokio::test]
async fn a_list_from_one_step_fans_out_and_its_results_reach_the_join() {
    let worker = answers(&[(
        "list",
        r#"{"context_updates": {"files": ["a.rs", "b.rs", "c.rs"]}}"#,
    )]);
    let done = run(&worker, &read(EACH)).await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    let asks = worker.asks.lock().expect("no test panicked");
    for file in ["a.rs", "b.rs", "c.rs"] {
        let seen = asks
            .iter()
            .filter(|ask| ask.node == "check")
            .filter_map(|ask| ask.prompt.split_once("Check one file"))
            .filter(|(_, item)| item.contains(file));
        assert_eq!(seen.count(), 1, "{file}");
    }
    let join = &asks.last().expect("the join was asked").prompt;
    assert!(join.contains("Results of 3 parallel steps"), "{join}");
    assert!(join.contains("response.check"), "{join}");
}

#[tokio::test]
async fn an_empty_list_asks_nothing() {
    let worker = answers(&[("list", r#"{"context_updates": {"files": []}}"#)]);
    let done = run(&worker, &read(EACH)).await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(asked(&worker), ["list", "join"]);
}

#[tokio::test]
async fn conditions_labels_and_weights_choose_the_path() {
    let worker = answers(&[
        ("score", r#"{"context_updates": {"score": 7}}"#),
        ("pick", r#"{"preferred_next_label": "Deep"}"#),
    ]);
    let done = run(
        &worker,
        &read(
            r#"score [prompt="score"]; low [prompt="low"]; high [prompt="high"]
               pick [prompt="pick"]; deep [prompt="deep"]; quick [prompt="quick"]
               heavy [prompt="heavy"]; light [prompt="light"]
               gate [shape=diamond]
               start -> score -> gate
               gate -> high [condition="context.score > 5"]
               gate -> low
               high -> pick
               low -> pick
               pick -> quick [label="Quick"]
               pick -> deep [label="[D] Deep"]
               quick -> exit
               deep -> light [weight=1]
               deep -> heavy [weight=9]
               light -> exit
               heavy -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(asked(&worker), ["score", "high", "pick", "deep", "heavy"]);
}

#[tokio::test]
async fn an_unmet_goal_sends_the_run_back() {
    let tests = AtomicUsize::new(0);
    let worker = Script::new(
        |_| Ok("ok".into()),
        move |_, _| tests.fetch_add(1, Ordering::SeqCst) > 0,
    );
    let done = run(
        &worker,
        &read(
            r#"build [prompt="build"]
               test [script="cargo test --locked -p a", goal_gate=true, retry_target="build"]
               start -> build -> test -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(asked(&worker), ["build", "build"]);
}

#[tokio::test]
async fn a_loop_stops_at_its_visit_limit() {
    let worker = answers(&[("again", r#"{"preferred_next_label": "More"}"#)]);
    let done = run(
        &worker,
        &read(
            r#"again [prompt="again", max_visits=3]
               start -> again
               again -> again [label="More"]
               again -> exit [label="Done"]"#,
        ),
    )
    .await;
    assert_ne!(done.status, RunStatus::Success);
    assert_eq!(asked(&worker).len(), 3);
}

#[tokio::test]
async fn a_restart_edge_begins_again_with_a_clean_slate() {
    let plans = AtomicUsize::new(0);
    let worker = Script::new(
        move |ask| {
            Ok(match ask.node.as_str() {
                "plan" => format!("plan {}", plans.fetch_add(1, Ordering::SeqCst)),
                "judge" if ask.prompt.contains("plan 0") => {
                    r#"{"preferred_next_label": "Restart"}"#.into()
                }
                _ => r#"{"preferred_next_label": "Keep"}"#.into(),
            })
        },
        |_, _| true,
    );
    let done = run(
        &worker,
        &read(
            r#"plan [prompt="plan"]; judge [prompt="judge", fidelity="summary:high"]
               start -> plan -> judge
               judge -> plan [label="Restart", loop_restart=true]
               judge -> exit [label="Keep"]"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(asked(&worker), ["plan", "judge", "plan", "judge"]);
    assert!(!prompt_of(&worker, "judge").contains("plan 0"));
}

#[tokio::test]
async fn a_failure_can_be_accepted() {
    let worker = Script::new(|_| Ok("ok".into()), |_, _| false);
    for (policy, status) in [
        (r#"on_failure="succeed""#, RunStatus::Success),
        (r#"on_failure="exit""#, RunStatus::Failed),
    ] {
        let body = format!(
            r#"test [script="cargo test --locked -p a", {policy}]; after [prompt="after"]
               start -> test -> after -> exit"#
        );
        let done = run(&worker, &read(&body)).await;
        assert_eq!(done.status, status, "{policy}: {done:?}");
    }
}

/// Never finishes anything.
struct Stuck;

#[async_trait]
impl Worker for Stuck {
    async fn ask(&self, _: Ask) -> Result<Reply, StepError> {
        pending().await
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn stuck_models_and_tests_run_out_of_time() {
    for (step, minutes) in [
        (
            r#"step [prompt="think", timeout="5m", on_failure="exit"]"#,
            5,
        ),
        (
            r#"step [script="cargo test --locked -p a", timeout="5m", on_failure="exit"]"#,
            5,
        ),
        (
            r#"step [script="cargo check --locked -p a", on_failure="exit"]"#,
            10,
        ),
    ] {
        let started = tokio::time::Instant::now();
        let done = workflows(Arc::new(Stuck))
            .run(
                "run",
                &read(&format!("{step}; start -> step -> exit")),
                &Controls::default(),
            )
            .await
            .expect("the run finishes");
        assert_ne!(done.status, RunStatus::Success, "{step}");
        let took = started.elapsed().as_secs();
        assert!(
            (minutes * 60..(minutes + 1) * 60).contains(&took),
            "{step} took {took} s"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_run_is_cancelled_by_the_watchdog() {
    let started = tokio::time::Instant::now();
    let done = workflows(Arc::new(Stuck))
        .run(
            "run",
            &read(r#"graph [stall_timeout="2m"]; step [prompt="think"]; start -> step -> exit"#),
            &Controls::default(),
        )
        .await
        .expect("the run finishes");
    assert_eq!(done.status, RunStatus::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(3 * 60));
}

#[tokio::test(start_paused = true)]
async fn a_wait_waits_and_an_unanswered_question_takes_its_default() {
    let worker = answers(&[]);
    let started = tokio::time::Instant::now();
    let done = run(
        &worker,
        &read(
            r#"pause [shape=insulator, duration="10m"]
               ask [shape=hexagon, label="Ship?", timeout="1h", human.default_choice="no"]
               yes [prompt="yes"]; no [prompt="no"]
               start -> pause -> ask
               ask -> yes [label="[Y] Yes"]
               ask -> no [label="[N] No"]
               yes -> exit
               no -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    assert_eq!(asked(&worker), ["no"]);
    assert!(started.elapsed() >= Duration::from_secs(70 * 60));
}

#[tokio::test]
async fn model_settings_reach_the_worker() {
    let worker = answers(&[]);
    let done = run(
        &worker,
        &read(
            r#"graph [model_stylesheet="* { model: qwen; } .hard { model: sol; reasoning_effort: high; }"]
               easy [prompt="a"]
               hard [prompt="b", class="hard", provider="openai", permissions="read-only"]
               start -> easy -> hard -> exit"#,
        ),
    )
    .await;
    assert_eq!(done.status, RunStatus::Success, "{done:?}");
    let asks = worker.asks.lock().expect("no test panicked");
    let seen: Vec<_> = asks
        .iter()
        .map(|ask| {
            (
                ask.model.as_deref(),
                ask.provider.as_deref(),
                ask.reasoning_effort.as_deref(),
                ask.access,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (Some("qwen"), None, None, AgentPermissions::Full),
            (
                Some("sol"),
                Some("openai"),
                Some("high"),
                AgentPermissions::ReadOnly
            ),
        ]
    );
}

#[test]
fn settings_that_would_be_ignored_are_refused() {
    for step in [
        r#"step [prompt="p", backend="acp", acp.command="claude"]"#,
        r#"step [prompt="p", output_schema="{\"type\":\"nonsense\"}"]"#,
        r#"step [prompt="p", colour="red"]"#,
        r#"step [script="cargo test --locked -p a", language="python"]"#,
        r#"step [script="cargo test --locked -p a", output_schema="routing"]"#,
        r#"step [script="cargo test --locked -p a", stdin_source="context.x"]"#,
    ] {
        let text = graph(&format!("{step}; start -> step -> exit"));
        let errors = Workflow::read("t.dot", &text, &NoFiles, &[]);
        assert!(errors.is_err(), "{step}");
    }
}

/// Fabro's documentation counts loops this way, but no engine fills it in.
#[test]
fn a_condition_that_could_never_hold_is_refused() {
    let read = |condition: &str| {
        let text = graph(&format!(
            r#"work [prompt="w"]; gate [shape=diamond]; start -> work -> gate;
               gate -> exit [condition="{condition}"]; gate -> work"#
        ));
        Workflow::read("t.dot", &text, &NoFiles, &[])
    };
    for condition in [
        "context.internal.node_visit_count >= 5",
        "internal.node_visit_count >= 5",
        "context.done=true || !current_node=work",
        "context.done=true && !(outcome=failed)",
        "failure_signature=x",
    ] {
        let errors = read(condition).err().unwrap_or_default();
        assert!(
            errors.iter().any(|error| error.contains("gate")),
            "{condition}"
        );
    }
    read("context.done=true && outcome=succeeded").expect("an ordinary condition is fine");
}

/// Forks, a loop, a child workflow and a failure in one run, stopped after
/// every possible write and continued.
#[tokio::test]
async fn a_crash_anywhere_in_a_large_graph_changes_nothing() {
    let body = r#"
        list  [prompt="list"]
        each  [shape=component, for_each="context.files"]
        look  [shape=tab, prompt="look"]
        join  [shape=tripleoctagon]
        child [shape=house, manager.poll_interval="1ms", stack.child_dot_source="digraph C { start [shape=Mdiamond]; exit [shape=Msquare]; inner [prompt=\"inner\"]; start -> inner -> exit }"]
        test  [script="cargo test --locked -p a"]
        start -> list -> each -> look -> join -> child -> test
        test -> exit [condition="outcome=succeeded"]
        test -> child
    "#;
    let worker = || {
        Script::new(
            |ask| {
                Ok(if ask.node == "list" {
                    r#"{"context_updates": {"files": ["a", "b"]}}"#.into()
                } else {
                    "ok".into()
                })
            },
            |_, _| true,
        )
    };
    let workflow = read(body);
    let first = worker();
    let expected = run(&first, &workflow).await;
    assert_eq!(expected.status, RunStatus::Success, "{expected:?}");
    let mut calls = asked(&first);
    calls.sort_unstable();
    let controls = Controls::default();
    let mut crashes = 0;
    for left in 0.. {
        let store: Arc<dyn RunStore> = Arc::new(MemoryRunStore::new());
        let worker = worker();
        let with = |store: Arc<dyn RunStore>| Workflows {
            store,
            ..workflows(worker.clone())
        };
        let broken = Arc::new(Crashes {
            inner: store.clone(),
            left: Arc::new(AtomicUsize::new(left)),
        });
        if with(broken).run("run", &workflow, &controls).await.is_ok() {
            break;
        }
        crashes += 1;
        let again = with(store)
            .run("run", &workflow, &controls)
            .await
            .unwrap_or_else(|error| panic!("after {left} writes: {error}"));
        assert_eq!(again, expected, "after {left} writes");
        let mut paid = asked(&worker);
        paid.sort_unstable();
        assert_eq!(paid, calls, "after {left} writes");
    }
    assert!(crashes > 100, "only {crashes} crash points were tried");
}

/// Changes a file, then says something the step can't use.
struct Careless(Mutex<Vec<String>>);

#[async_trait]
impl Worker for Careless {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        self.0.lock().expect("no test panicked").push(ask.prompt);
        Ok(Reply {
            text: "nothing useful".into(),
            files: vec!["src/changed.rs".into()],
        })
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        unreachable!("no check here")
    }
}

#[tokio::test]
async fn files_changed_by_a_failed_step_are_still_reported() {
    let worker = Arc::new(Careless(Mutex::default()));
    let workflow = read(
        r#"edit [prompt="edit", output_schema=routing, output_retries=0]
           next [prompt="next", fidelity="summary:high"]; start -> edit -> next -> exit"#,
    );
    workflows(worker.clone())
        .run("run", &workflow, &Controls::default())
        .await
        .expect("the run ends");
    let prompts = worker.0.lock().expect("no test panicked");
    assert!(prompts[1].contains("src/changed.rs"), "{}", prompts[1]);
}

/// Answers a question with whatever the test chose.
struct Says(steps::Answer);

#[async_trait]
impl Interviewer for Says {
    async fn reply(&self, request: InterviewRequest, _: CancellationToken) -> InterviewReply {
        InterviewReply::Answered(self.0.clone().for_question(&request.question.id))
    }
}

#[tokio::test]
async fn people_can_write_an_answer_or_choose_several() {
    let gate = |settings: &str| {
        read(&format!(
            r#"ask [shape=hexagon, label="What next?"{settings}]; a [prompt="a"]; b [prompt="b"]
               other [prompt="other"]; start -> ask
               ask -> a [label="[A] First"]; ask -> b [label="[B] Second"]; ask -> other [freeform=true]
               a -> exit; b -> exit; other -> exit"#
        ))
    };
    for (settings, answer, step, told) in [
        ("", steps::Answer::text("rename it"), "other", "rename it"),
        ("", steps::Answer::choice("B"), "b", "Second"),
        (
            ", question_type=multi_select",
            steps::Answer::choices(["B", "A"]),
            "b",
            "Second",
        ),
    ] {
        let worker = answers(&[]);
        let workflows = Workflows {
            people: Arc::new(Says(answer.clone())),
            ..workflows(worker.clone())
        };
        let done = workflows
            .run("run", &gate(settings), &Controls::default())
            .await;
        assert_eq!(done.expect("the run ends").status, RunStatus::Success);
        assert_eq!(asked(&worker), [step], "{answer:?}");
        let run = workflows.inspect("run").await.expect("the run replays");
        let kv = &run.executions[0]
            .engine
            .as_ref()
            .expect("it ran")
            .context
            .kv;
        assert!(format!("{kv:?}").contains(told), "{kv:?}");
    }
}

#[tokio::test]
async fn a_random_choice_follows_the_weights() {
    let workflow = read(
        r#"pick [shape=diamond, selection=random]; a [prompt="a"]; b [prompt="b"]
           start -> pick; pick -> a [weight=9]; pick -> b [weight=1]; a -> exit; b -> exit"#,
    );
    let mut picked_a = 0;
    for _ in 0..300 {
        let worker = answers(&[]);
        run(&worker, &workflow).await;
        picked_a += usize::from(asked(&worker) == ["a"]);
    }
    assert!(
        (240..=295).contains(&picked_a),
        "a was picked {picked_a} of 300 times"
    );
}
