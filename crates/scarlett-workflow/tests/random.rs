//! Made-up workflows, run to the end, then run again with the store failing
//! or the run cancelled partway. `SCARLETT_RANDOM_RUNS` sets how many, and
//! `SCARLETT_RANDOM_SEED` where to start.

#[allow(dead_code)]
mod support;

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ir::RunStatus;
use scarlett_workflow::store::{MemoryRunStore, RunStore};
use scarlett_workflow::{
    Ask, Check, Controls, InterviewReply, InterviewRequest, Interviewer, NoFiles, Reply, Report,
    StepError, Worker, Workflow, Workflows,
};
use support::{Crashes, Visit, path};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

/// A repeatable source of choices.
struct Dice(u64);

impl Dice {
    fn of(seed: u64, about: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        (seed, about).hash(&mut hasher);
        Self(hasher.finish() | 1)
    }

    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 >> 33).expect("31 bits fit") % sides
    }

    fn one_in(&mut self, sides: usize) -> bool {
        self.roll(sides) == 0
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }
}

const CONDITIONS: &[&str] = &[
    "outcome=failed",
    "outcome=succeeded",
    "outcome!=succeeded",
    "outcome=partially_succeeded",
    "outcome=skipped",
    "context.flag=red",
    "context.flag!=red && outcome=succeeded",
    "context.flag=blue || context.flag=red",
    "context.count >= 2",
    "!context.flag",
];

fn settings(dice: &mut Dice) -> String {
    let mut text = format!("max_visits={}", 2 + dice.roll(3));
    let mut maybe = |chance: usize, setting: &str, dice: &mut Dice| {
        if dice.one_in(chance) {
            let _ = write!(text, ", {setting}");
        }
    };
    maybe(3, "max_retries=2", dice);
    maybe(6, "on_failure=succeed", dice);
    maybe(6, "on_failure=exit", dice);
    maybe(6, "allow_partial=true", dice);
    maybe(6, "goal_gate=true", dice);
    maybe(4, "output_schema=routing", dice);
    maybe(4, "fidelity=full, thread_id=main", dice);
    maybe(5, "fidelity=truncate", dice);
    // Later settings win, so two of one kind are fine.
    text
}

/// A chain of steps of every kind with extra paths forward and back.
fn workflow(seed: u64) -> String {
    let mut dice = Dice::of(seed, "workflow");
    let steps = 2 + dice.roll(7);
    let mut text = String::from("digraph T { start [shape=Mdiamond]; exit [shape=Msquare];\n");
    if dice.one_in(2) {
        text.push_str("graph [retry_target=s0];\n");
    }
    // Where a path into each step arrives, and where the step's own begin.
    let mut leaves = Vec::new();
    for i in 0..steps {
        let own = settings(&mut dice);
        let mut from = format!("s{i}");
        let _ = match dice.roll(9) {
            0..=2 => writeln!(text, "s{i} [prompt=\"do {i}\", {own}];"),
            3 => writeln!(text, "s{i} [shape=tab, prompt=\"say {i}\", {own}];"),
            4 => writeln!(
                text,
                "s{i} [script=\"cargo check --locked -p p{i}\", max_visits=3];"
            ),
            5 => writeln!(text, "s{i} [shape=diamond, max_visits=3];"),
            6 => writeln!(
                text,
                "s{i} [shape=insulator, duration=\"{}s\"];",
                1 + dice.roll(90)
            ),
            7 => {
                from = format!("j{i}");
                let branches = 2 + dice.roll(3);
                let _ = writeln!(
                    text,
                    "s{i} [shape=component, max_parallel={}]; j{i} [shape=tripleoctagon];",
                    1 + dice.roll(3)
                );
                (0..branches).try_for_each(|b| {
                    writeln!(
                        text,
                        "b{i}_{b} [prompt=\"branch {b}\"]; s{i} -> b{i}_{b} -> j{i};"
                    )
                })
            }
            _ => writeln!(
                text,
                "s{i} [shape=house, manager.poll_interval=\"1s\", stack.child_dot_source=\"digraph C {{ start [shape=Mdiamond]; exit [shape=Msquare]; c{i} [prompt=\\\"child\\\"]; start -> c{i} -> exit }}\"];"
            ),
        };
        leaves.push(from);
    }
    text.push_str("start -> s0;\n");
    for (i, from) in leaves.iter().enumerate() {
        let next = if i + 1 == steps {
            "exit".to_owned()
        } else {
            format!("s{}", i + 1)
        };
        for _ in 0..dice.roll(3) {
            let to = match dice.roll(steps + 1) {
                to if to == steps => "exit".to_owned(),
                to => format!("s{to}"),
            };
            let restart = if dice.one_in(8) && to != "exit" {
                ", loop_restart=true"
            } else {
                ""
            };
            let condition = dice.pick(CONDITIONS);
            let weight = dice.roll(3);
            let _ = writeln!(
                text,
                "{from} -> {to} [condition=\"{condition}\", weight={weight}{restart}];"
            );
        }
        let label = if dice.one_in(4) {
            " [label=\"[N] Next\"]"
        } else {
            ""
        };
        let _ = writeln!(text, "{from} -> {next}{label};");
    }
    text.push('}');
    text
}

/// Decides every answer from the seed and the call's own name, so the same
/// call gets the same answer in every run, before or after a crash.
struct Chance {
    seed: u64,
    calls: Mutex<BTreeMap<String, usize>>,
    after_the_end: AtomicUsize,
    ended: CancellationToken,
}

impl Chance {
    fn new(seed: u64) -> Arc<Self> {
        Arc::new(Self {
            seed,
            calls: Mutex::default(),
            after_the_end: AtomicUsize::new(0),
            ended: CancellationToken::new(),
        })
    }

    fn note(&self, key: &str) {
        if self.ended.is_cancelled() {
            self.after_the_end.fetch_add(1, Ordering::SeqCst);
        }
        let mut calls = self.calls.lock().expect("no test panicked");
        *calls.entry(key.to_owned()).or_default() += 1;
    }

    async fn called(&self, key: &str) -> Dice {
        self.note(key);
        let mut dice = Dice::of(self.seed, key);
        sleep(Duration::from_millis(1 + dice.roll(5000) as u64)).await;
        dice
    }

    fn keys(&self) -> Vec<String> {
        let calls = self.calls.lock().expect("no test panicked");
        calls.keys().cloned().collect()
    }
}

#[async_trait]
impl Worker for Chance {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        let mut dice = self.called(&ask.key).await;
        let text = match dice.roll(12) {
            0 => return Err(StepError::retry("busy")),
            1 => return Err(StepError::failed("provider", "refused")),
            2 => r#"{"outcome": "failed", "failure_reason": "no"}"#.into(),
            3 => r#"{"outcome": "partially_succeeded"}"#.into(),
            4 => r#"{"outcome": "skipped"}"#.into(),
            5 => r#"{"preferred_next_label": "Next"}"#.into(),
            6 => format!(r#"{{"suggested_next_ids": ["s{}", "exit"]}}"#, dice.roll(6)),
            7 => r#"{"outcome": "bananas"}"#.into(),
            8 => format!(
                r#"{{"context_updates": {{"flag": "{}", "count": {}}}}}"#,
                dice.pick(&["red", "blue", ""]),
                dice.roll(4)
            ),
            _ => "done \u{0} \u{1F980} \"quoted\" {not json}".into(),
        };
        let files = if dice.one_in(3) {
            vec!["src/a.rs".into()]
        } else {
            Vec::new()
        };
        Ok(Reply { text, files })
    }

    async fn check(&self, key: &str, _: Check) -> Result<Report, StepError> {
        let passed = !self.called(key).await.one_in(3);
        let output = if passed { "ok" } else { "1 failed" }.to_owned();
        Ok(Report { passed, output })
    }
}

#[async_trait]
impl Interviewer for Chance {
    async fn reply(&self, _: InterviewRequest, _: CancellationToken) -> InterviewReply {
        InterviewReply::Cancelled
    }
}

fn on(store: Arc<dyn RunStore>, worker: &Arc<Chance>) -> Workflows {
    Workflows {
        store,
        worker: worker.clone(),
        people: worker.clone(),
    }
}

#[derive(Debug, PartialEq)]
struct Ended {
    status: RunStatus,
    path: Vec<Visit>,
    context: String,
}

async fn ended(workflows: &Workflows, status: RunStatus) -> Ended {
    let run = workflows.inspect("run").await.expect("the run can be read");
    assert!(run.complete, "{:?}", run.incomplete);
    for execution in &run.executions {
        assert_eq!(execution.log.replay, "verified");
    }
    let last = run
        .executions
        .iter()
        .rfind(|one| one.invocation == run.root.invocation);
    let engine = last.and_then(|last| last.engine.as_ref());
    Ended {
        status,
        path: path(&run),
        context: format!("{:?}", engine.map(|engine| &engine.context.kv)),
    }
}

fn seeds(count: u64) -> std::ops::Range<u64> {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    let first = number("SCARLETT_RANDOM_SEED").unwrap_or(1);
    first..first + number("SCARLETT_RANDOM_RUNS").unwrap_or(count)
}

/// Each seed's workflow, and how it ends when nothing goes wrong.
async fn undisturbed(seed: u64) -> (Workflow, Ended, Vec<String>) {
    let text = workflow(seed);
    let workflow = Workflow::read("random.dot", &text, &NoFiles, &[])
        .unwrap_or_else(|errors| panic!("seed {seed}: {errors:?}\n{text}"));
    let worker = Chance::new(seed);
    let workflows = on(Arc::new(MemoryRunStore::new()), &worker);
    let done = workflows
        .run("run", &workflow, &Controls::default())
        .await
        .unwrap_or_else(|error| panic!("seed {seed}: {error}\n{text}"));
    let ended = ended(&workflows, done.status).await;
    (workflow, ended, worker.keys())
}

#[tokio::test(start_paused = true)]
async fn a_made_up_workflow_ends_the_same_way_every_time() {
    let mut statuses = BTreeMap::<String, usize>::new();
    let mut steps = HashSet::new();
    for seed in seeds(150) {
        let (_, first, calls) = undisturbed(seed).await;
        let (_, second, again) = undisturbed(seed).await;
        assert_eq!(first, second, "seed {seed}\n{}", workflow(seed));
        assert_eq!(calls, again, "seed {seed}");
        *statuses.entry(first.status.to_string()).or_default() += 1;
        steps.extend(first.path.into_iter().map(|(_, outcome)| outcome));
    }
    println!("{statuses:?} {steps:?}");
    assert!(
        statuses.len() > 1,
        "the workflows are too alike: {statuses:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_made_up_workflow_survives_crash_after_crash() {
    let mut crashes = 0;
    for seed in seeds(150) {
        let (workflow, expected, calls) = undisturbed(seed).await;
        let mut dice = Dice::of(seed, "crashes");
        let store: Arc<dyn RunStore> = Arc::new(MemoryRunStore::new());
        let worker = Chance::new(seed);
        let mut tries = 0;
        let status = loop {
            tries += 1;
            assert!(tries < 500, "seed {seed} makes no progress");
            // Longer each time, so the run always gets further in the end.
            let left = Arc::new(AtomicUsize::new(dice.roll(20 + tries * 10)));
            let inner = store.clone();
            let failing = Arc::new(Crashes { inner, left });
            let run = on(failing, &worker);
            match run.run("run", &workflow, &Controls::default()).await {
                Ok(done) => break done.status,
                Err(_) => crashes += 1,
            }
        };
        let actual = ended(&on(store, &worker), status).await;
        assert_eq!(actual, expected, "seed {seed}\n{}", self::workflow(seed));
        assert_eq!(
            worker.keys(),
            calls,
            "seed {seed}\n{}",
            self::workflow(seed)
        );
    }
    println!("{crashes} crashes");
    assert!(crashes > 300, "only {crashes} crashes");
}

#[tokio::test(start_paused = true)]
async fn a_made_up_workflow_can_be_cancelled_at_any_moment() {
    let mut cancelled = 0;
    for seed in seeds(150) {
        let text = workflow(seed);
        let workflow = Workflow::read("random.dot", &text, &NoFiles, &[]).expect("runnable");
        let worker = Chance::new(seed);
        let workflows = on(Arc::new(MemoryRunStore::new()), &worker);
        let controls = Controls::default();
        let after = Duration::from_millis(Dice::of(seed, "cancel").roll(20_000) as u64);
        let run = workflows.run("run", &workflow, &controls);
        let stop = async {
            sleep(after).await;
            controls.stop.cancel();
        };
        let patience = Duration::from_secs(60 * 60);
        let (done, ()) = tokio::join!(tokio::time::timeout(patience, run), stop);
        worker.ended.cancel();
        let done = done
            .unwrap_or_else(|_| panic!("seed {seed} ignored the cancel\n{text}"))
            .unwrap_or_else(|error| panic!("seed {seed}: {error}\n{text}"));
        cancelled += usize::from(done.status == RunStatus::Cancelled);
        ended(&workflows, done.status).await;
        sleep(patience).await;
        let late = worker.after_the_end.load(Ordering::SeqCst);
        assert_eq!(late, 0, "seed {seed} kept working\n{text}");
    }
    println!("{cancelled} cancelled");
    assert!(cancelled > 20, "only {cancelled} were still running");
}

/// Damages `text` in a few places.
fn damage(text: &str, dice: &mut Dice) -> String {
    const SCRAPS: &[&str] = &[
        "",
        "\"",
        "}",
        "{",
        "[",
        "]",
        "->",
        ";",
        "\\",
        "{{ inputs.x }}",
        "{% include \"a\" %}",
        "\u{0}",
        "\u{1F980}",
        "99999999999999999999",
        "-1",
        "@",
        "digraph",
        "=",
        ",",
        "\n",
        "for_each=\"context.x\"",
        "import=\"random.dot\"",
        "shape=house",
    ];
    let mut letters: Vec<char> = text.chars().collect();
    for _ in 0..=dice.roll(4) {
        let at = dice.roll(letters.len().max(1)).min(letters.len());
        let end = (at + dice.roll(12)).min(letters.len());
        letters.splice(at..end, dice.pick(SCRAPS).chars());
    }
    letters.into_iter().collect()
}

#[test]
fn damaged_files_are_refused_and_never_crash_the_reader() {
    let settings = "_version = 1\n[run]\ngoal = \"g\"\n[run.inputs]\nx = \"1\"\n[run.model]\nname = \"m\"\n[run.model.fallbacks]\n\"m\" = [\"p:n\"]\n[run.environment]\nid = \"e\"\n[environments.e]\nprovider = \"local\"\n";
    let mut accepted = 0;
    let mut refused = 0;
    for seed in seeds(3000) {
        let mut dice = Dice::of(seed, "damage");
        let mut text = workflow(seed);
        let mut settings = settings.to_owned();
        match seed % 3 {
            0 => text = damage(&text, &mut dice),
            1 => settings = damage(&settings, &mut dice),
            // Whole lines go missing or come twice.
            _ => {
                let lines = text
                    .lines()
                    .map(|line| line.repeat([1, 1, 1, 0, 2][dice.roll(5)]));
                text = lines.collect::<Vec<_>>().join("\n");
            }
        }
        let files = scarlett_workflow::MapFiles(BTreeMap::from([
            ("workflow.toml".to_owned(), settings),
            ("random.dot".to_owned(), text.clone()),
        ]));
        match Workflow::read("random.dot", &text, &files, &[]) {
            Ok(_) => accepted += 1,
            Err(why) => {
                assert!(!why.is_empty(), "seed {seed} was refused without a reason");
                refused += 1;
            }
        }
    }
    println!("{accepted} accepted, {refused} refused");
    assert!(accepted > 40 && refused > 1000);
}

#[test]
fn a_script_is_one_of_three_commands_or_nothing() {
    const WORDS: &[&str] = &[
        "cargo",
        "test",
        "check",
        "--locked",
        "-p",
        "scarlett-core",
        "a::b",
        "--",
        "-",
        "--config",
        ";",
        "&&",
        "|",
        "$(id)",
        "`id`",
        "'",
        "\"",
        "\\",
        "\n",
        "#",
        ">",
        "rm",
        "../x",
        "a b",
        "",
        "\u{0}",
        "é",
        "+nightly",
        "--manifest-path",
    ];
    let mut accepted = 0;
    for seed in seeds(200_000) {
        let mut dice = Dice::of(seed, "script");
        let mut words = vec!["cargo", "test", "--locked", "-p", "core"];
        if dice.one_in(2) {
            words[1] = "check";
        }
        for _ in 0..dice.roll(4) {
            let at = dice.roll(words.len() + 1);
            if at < words.len() && dice.one_in(2) {
                words[at] = dice.pick(WORDS);
            } else {
                words.insert(at, dice.pick(WORDS));
            }
        }
        let script = words.join(if dice.one_in(9) { "" } else { " " });
        let Ok(check) = Check::parse(&script) else {
            continue;
        };
        accepted += 1;
        let plain = check.to_string();
        assert_eq!(Check::parse(&plain).as_ref(), Ok(&check), "{script:?}");
        let words: Vec<_> = plain.split(' ').collect();
        let known = matches!(
            words.as_slice(),
            ["cargo", "test", "--locked", "-p", _]
                | ["cargo", "test", "--locked", "-p", _, _]
                | ["cargo", "check", "--locked", "-p", _]
        );
        let safe = |word: &&str| {
            !word.starts_with('-')
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-:".contains(c))
        };
        assert!(
            known && words[4..].iter().all(safe),
            "{script:?} became {plain:?}"
        );
    }
    assert!(accepted > 1000, "only {accepted} were accepted");
}
