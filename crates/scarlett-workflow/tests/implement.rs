#[allow(dead_code)]
mod support;

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use ir::RunStatus;
use scarlett_workflow::store::{MemoryRunStore, RunStore};
use scarlett_workflow::{
    AgentPermissions, Controls, Finished, NoFiles, RunError, StepError, Workflow, Workflows,
};
use support::{Crashes, Person, Script};

const IMPLEMENT: &str = include_str!("../workflows/implement.dot");
const INPUTS: [(&str, &str); 2] = [("card", "Add a retry limit"), ("package", "scarlett-core")];

fn read(text: &str) -> Workflow {
    Workflow::read("test.dot", text, &NoFiles, &INPUTS).expect("the workflow is runnable")
}

/// Answers every prompt, and passes tests only on `fixed_by`'s work.
fn fixed_by(author: &'static str) -> Arc<Script> {
    Script::new(
        |ask| Ok(format!("found by {}", ask.node)),
        move |last, _| last == author,
    )
}

fn workflows(store: Arc<dyn RunStore>, worker: &Arc<Script>) -> Workflows {
    Workflows {
        store,
        worker: worker.clone(),
        people: Arc::new(Person(None)),
    }
}

async fn implement(worker: &Arc<Script>) -> Finished {
    workflows(Arc::new(MemoryRunStore::new()), worker)
        .run("card-1", &read(IMPLEMENT), &Controls::default())
        .await
        .expect("the run finishes")
}

#[tokio::test]
async fn a_local_success_never_calls_a_paid_model() {
    let worker = fixed_by("local");
    let run = implement(&worker).await;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.steps, ["start", "local", "test_local", "exit"]);
    assert_eq!(worker.models(), ["local-coder"]);
}

#[tokio::test]
async fn failed_tests_escalate_one_tier_at_a_time() {
    let worker = fixed_by("luna");
    let run = implement(&worker).await;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        worker.models(),
        ["local-coder", "local-coder", "gpt-6-luna"]
    );
    let asks = worker.asks.lock().expect("no test panicked");
    let luna = asks.last().expect("Luna was asked");
    assert!(
        luna.prompt.contains("repair: 1 test failed"),
        "{}",
        luna.prompt
    );
}

#[tokio::test]
async fn running_out_of_tries_fails_the_run() {
    let run = implement(&fixed_by("nobody")).await;
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.failure.is_some_and(|why| why.contains("1 test failed")));
}

/// Stops the store after every possible number of writes, then continues on
/// a working one. Each run must end the same way without a second paid call.
#[tokio::test]
async fn a_crash_after_any_write_changes_nothing() {
    let expected = implement(&fixed_by("luna")).await;
    let mut crashes = 0;
    for left in 0.. {
        let inner: Arc<dyn RunStore> = Arc::new(MemoryRunStore::new());
        let worker = fixed_by("luna");
        let broken = Arc::new(Crashes {
            inner: inner.clone(),
            left: Arc::new(AtomicUsize::new(left)),
        });
        let controls = Controls::default();
        let first = workflows(broken, &worker)
            .run("card-1", &read(IMPLEMENT), &controls)
            .await;
        if first.is_ok() {
            break;
        }
        crashes += 1;
        let second = workflows(inner, &worker)
            .run("card-1", &read(IMPLEMENT), &controls)
            .await
            .unwrap_or_else(|error| panic!("after {left} writes: {error}"));
        assert_eq!(second, expected, "after {left} writes");
        assert_eq!(worker.models().len(), 3, "after {left} writes");
    }
    assert!(crashes > 50, "only {crashes} crash points were tried");
}

#[tokio::test]
async fn a_fork_reruns_one_step_and_leaves_the_source_alone() {
    let store: Arc<dyn RunStore> = Arc::new(MemoryRunStore::new());
    let controls = Controls::default();
    let failing = workflows(store.clone(), &fixed_by("nobody"));
    let source = failing
        .run("card-1", &read(IMPLEMENT), &controls)
        .await
        .expect("the source finishes");
    assert_eq!(source.status, RunStatus::Failed);

    let worker = fixed_by("luna");
    let working = workflows(store, &worker);
    working
        .fork("card-1", "luna", "card-1b")
        .await
        .expect("the run forks");
    let copy = working
        .resume("card-1b", &controls)
        .await
        .expect("the fork finishes");
    assert_eq!(copy.status, RunStatus::Success);
    assert_eq!(worker.models(), ["gpt-6-luna"]);
    assert!(matches!(
        working.fork("card-1", "nowhere", "card-1c").await,
        Err(RunError::NoSuchStep(_))
    ));
}

const SIMPLIFY: &str = include_str!("../workflows/simplify.dot");
const DONE: &str = include_str!("../workflows/definition-of-done.dot");

#[tokio::test]
async fn simplify_reviews_applies_and_repairs() {
    for (author, asked) in [("apply", 4), ("repair", 5)] {
        let worker = fixed_by(author);
        let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
            .run("s", &read(SIMPLIFY), &Controls::default())
            .await
            .expect("the run finishes");
        assert_eq!(run.status, RunStatus::Success, "{run:?}");
        assert_eq!(worker.models().len(), asked);
        let asks = worker.asks.lock().expect("no test panicked");
        let apply = asks.iter().find(|ask| ask.node == "apply");
        let prompt = &apply.expect("the findings are applied").prompt;
        assert!(prompt.contains("found by reuse"), "{prompt}");
    }
}

#[tokio::test]
async fn an_unfinished_spec_is_audited_again_after_each_fix() {
    let audits = AtomicUsize::new(0);
    let worker = Script::new(
        move |ask| {
            if ask.node != "audit" {
                return Ok("fixed".into());
            }
            let met = audits.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2;
            Ok(if met {
                r#"{"preferred_next_label": "Done"}"#.into()
            } else {
                r#"{"preferred_next_label": "Fix", "context_updates": {"unmet": ["S1.4 has no test"]}}"#.into()
            })
        },
        |_, _| true,
    );
    let inputs = [("spec", "docs/spec.md"), ("package", "scarlett-core")];
    let workflow =
        Workflow::read("done.dot", DONE, &NoFiles, &inputs).expect("the workflow is runnable");
    let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
        .run("d", &workflow, &Controls::default())
        .await
        .expect("the run finishes");
    assert_eq!(run.status, RunStatus::Success, "{run:?}");
    let asks = worker.asks.lock().expect("no test panicked");
    let nodes: Vec<_> = asks.iter().map(|ask| &*ask.node).collect();
    assert_eq!(nodes, ["audit", "fix", "audit", "fix", "audit"]);
    assert!(
        asks[1].prompt.contains("S1.4 has no test"),
        "{}",
        asks[1].prompt
    );
}

/// Fails every model in `down`. The tests always pass, as they would on code
/// nobody changed.
fn without(down: &'static [&'static str]) -> Arc<Script> {
    Script::new(
        |ask| match down.contains(&&*ask.node) {
            true => Err(StepError::failed("server", "the model is down")),
            false => Ok(r#"{"preferred_next_label": "Done"}"#.into()),
        },
        |_, _| true,
    )
}

#[tokio::test]
async fn a_model_that_is_down_never_counts_as_done() {
    let inputs = [INPUTS[0], INPUTS[1], ("spec", "docs/spec.md")];
    let cases: [(&str, &[&str], RunStatus); 6] = [
        (IMPLEMENT, &["local"], RunStatus::Success),
        (IMPLEMENT, &["local", "luna"], RunStatus::Success),
        (IMPLEMENT, &["local", "luna", "sol"], RunStatus::Failed),
        (SIMPLIFY, &["reuse"], RunStatus::Success),
        (SIMPLIFY, &["apply"], RunStatus::Failed),
        (DONE, &["audit"], RunStatus::Failed),
    ];
    for (text, down, status) in cases {
        let workflow =
            Workflow::read("t.dot", text, &NoFiles, &inputs).expect("the workflow is runnable");
        let worker = without(down);
        let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
            .run("down", &workflow, &Controls::default())
            .await
            .expect("the run finishes");
        assert_eq!(run.status, status, "{down:?}: {run:?}");
        if status == RunStatus::Success {
            assert!(!worker.models().is_empty(), "{down:?}: nobody did the work");
        }
    }
}

#[tokio::test]
async fn an_audit_that_does_not_say_done_is_not_done() {
    let worker = Script::new(
        |ask| {
            Ok(if ask.node == "audit" {
                r#"{"outcome": "succeeded"}"#.into()
            } else {
                "ok".into()
            })
        },
        |_, _| true,
    );
    let inputs = [("spec", "docs/spec.md"), ("package", "scarlett-core")];
    let workflow =
        Workflow::read("t.dot", DONE, &NoFiles, &inputs).expect("the workflow is runnable");
    let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
        .run("vague", &workflow, &Controls::default())
        .await
        .expect("the run finishes");
    assert_ne!(run.status, RunStatus::Success, "{run:?}");
}

const ASK_FIRST: &str = r#"digraph T {
    start [shape=Mdiamond]
    exit  [shape=Msquare]
    ship  [shape=hexagon, label="Ship it?"]
    build [prompt="build"]
    start -> ship
    ship -> build [label="[Y] Yes"]
    ship -> exit  [label="[N] No"]
    build -> exit
}"#;

#[tokio::test]
async fn a_person_chooses_the_path() {
    for (choice, built) in [("Y", true), ("N", false)] {
        let worker = fixed_by("");
        let run = Workflows {
            people: Arc::new(Person(Some(choice))),
            ..workflows(Arc::new(MemoryRunStore::new()), &worker)
        }
        .run("q", &read(ASK_FIRST), &Controls::default())
        .await
        .expect("the run finishes");
        assert_eq!(run.status, RunStatus::Success);
        assert_eq!(
            !worker.models().is_empty() || run.steps.contains(&"build".into()),
            built
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_waiting_for_a_person_is_not_stalled_and_can_be_cancelled() {
    let controls = Controls::default();
    let worker = fixed_by("");
    let workflows = workflows(Arc::new(MemoryRunStore::new()), &worker);
    let workflow = read(ASK_FIRST);
    let run = workflows.run("q", &workflow, &controls);
    tokio::pin!(run);
    let day = Duration::from_secs(24 * 60 * 60);
    assert!(tokio::time::timeout(day, &mut run).await.is_err());
    controls.stop.cancel();
    let run = run.await.expect("the run ends");
    assert_eq!(run.status, RunStatus::Cancelled);
    assert!(!run.steps.contains(&"build".into()));
}

#[tokio::test]
async fn the_same_failure_twice_ends_a_loop() {
    let text = r#"digraph T {
        start [shape=Mdiamond]
        exit  [shape=Msquare]
        fix   [prompt="fix"]
        test  [script="cargo test --locked -p scarlett-core"]
        start -> fix -> test
        test -> exit [condition="outcome=succeeded"]
        test -> fix
    }"#;
    let worker = fixed_by("nobody");
    let limit = std::num::NonZeroU32::new(2).expect("two is not zero");
    let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
        .run(
            "loop",
            &read(text).with_repeat_limit(limit),
            &Controls::default(),
        )
        .await
        .expect("the run finishes");
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.steps.iter().filter(|step| *step == "fix").count(),
        2,
        "{run:?}"
    );
}

#[tokio::test]
async fn branches_run_side_by_side_and_join() {
    let text = r#"digraph T {
        start   [shape=Mdiamond]
        exit    [shape=Msquare]
        fork    [shape=component]
        reuse   [shape=tab, prompt="Look for duplicated code"]
        speed   [shape=tab, prompt="Look for wasted work"]
        join    [shape=tripleoctagon]
        apply   [prompt="Fix what the reviews found"]
        start -> fork
        fork -> reuse -> join
        fork -> speed -> join
        join -> apply -> exit
    }"#;
    let worker = fixed_by("");
    let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
        .run("review", &read(text), &Controls::default())
        .await
        .expect("the run finishes");
    assert_eq!(run.status, RunStatus::Success, "{run:?}");
    let asks = worker.asks.lock().expect("no test panicked");
    let mut nodes: Vec<_> = asks
        .iter()
        .map(|ask| (&*ask.node, ask.access != AgentPermissions::ReadOnly))
        .collect();
    assert_eq!(nodes.pop(), Some(("apply", true)));
    nodes.sort_unstable();
    assert_eq!(nodes, [("reuse", false), ("speed", false)]);
}

#[tokio::test]
async fn a_step_that_asks_for_a_retry_gets_one() {
    let tries = AtomicUsize::new(0);
    let worker = Script::new(
        move |_| match tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => Err(StepError::retry("the model timed out")),
            _ => Ok("done".into()),
        },
        |_, _| true,
    );
    let text = IMPLEMENT.replace("local  [", "local  [max_retries=1, ");
    let run = workflows(Arc::new(MemoryRunStore::new()), &worker)
        .run("card-1", &read(&text), &Controls::default())
        .await
        .expect("the run finishes");
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.steps, ["start", "local", "test_local", "exit"]);
}

#[test]
fn an_unknown_command_is_refused_before_the_run_starts() {
    for (from, to) in [
        ("cargo test --locked", "cargo test"),
        ("cargo test --locked -p {{ inputs.package }}", "exit 1"),
    ] {
        let text = IMPLEMENT.replace(from, to);
        let errors = Workflow::read("t.dot", &text, &NoFiles, &INPUTS).expect_err("refused");
        assert!(
            errors.iter().any(|error| error.contains("not allowed")),
            "{errors:?}"
        );
    }
    let smuggled = [("card", "x"), ("package", "core; rm -rf /")];
    assert!(Workflow::read("t.dot", IMPLEMENT, &NoFiles, &smuggled).is_err());
    assert!(Workflow::read("t.dot", IMPLEMENT, &NoFiles, &[]).is_err());
}
