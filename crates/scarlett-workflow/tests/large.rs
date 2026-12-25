//! Runs that carry a lot of data, and runs whose caller goes away.

#[allow(dead_code)]
mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ir::RunStatus;
use scarlett_workflow::store::{Access, LogId, MemoryRunStore, RunKey, RunStore};
use scarlett_workflow::{
    Ask, Check, Controls, InterviewReply, InterviewRequest, Interviewer, NoFiles, Reply, Report,
    StepError, Worker, Workflow, Workflows,
};
use support::{Person, Script};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

fn read(body: &str) -> Workflow {
    let text = format!("digraph T {{ start [shape=Mdiamond]; exit [shape=Msquare]; {body} }}");
    Workflow::read("t.dot", &text, &NoFiles, &[]).expect("the workflow is runnable")
}

fn workflows(store: Arc<MemoryRunStore>, worker: Arc<dyn Worker>) -> Workflows {
    Workflows {
        store,
        worker,
        people: Arc::new(Person(None)),
    }
}

/// The size of each record a run saved, largest last.
async fn record_sizes(store: &MemoryRunStore, workflows: &Workflows, run: &str) -> Vec<usize> {
    let inspection = workflows.inspect(run).await.expect("the run replays");
    let logs = store
        .open(&RunKey::new(run), Access::Read)
        .await
        .expect("the run exists");
    let mut sizes = Vec::new();
    for execution in &inspection.executions {
        let log = LogId::Execution(execution.execution);
        let records = logs.read(&log).await.expect("the log can be read");
        sizes.extend(records.iter().map(|record| record.record.to_string().len()));
    }
    sizes.sort_unstable();
    sizes
}

/// Each lap's results used to hold the last lap's, inside every branch, so
/// a few laps filled the memory.
#[tokio::test]
async fn a_fork_in_a_loop_does_not_grow_with_each_lap() {
    let workflow = |laps: usize| {
        read(&format!(
            r#"all [shape=component, max_visits={laps}]; join [shape=tripleoctagon]
               a [prompt="a"]; b [prompt="b"]; c [prompt="c"]; d [prompt="d"]
               start -> all; all -> a -> join; all -> b -> join; all -> c -> join; all -> d -> join
               join -> exit [condition="context.never=true"]; join -> all"#
        ))
    };
    let mut largest = Vec::new();
    for laps in [3, 12] {
        let worker = Script::new(|_| Ok("a finding. ".repeat(100)), |_, _| true);
        let store = Arc::new(MemoryRunStore::new());
        let workflows = workflows(store.clone(), worker.clone());
        workflows
            .run("run", &workflow(laps), &Controls::default())
            .await
            .expect("the run ends");
        let asked = worker.asks.lock().expect("no test panicked").len();
        assert_eq!(asked, laps * 4);
        let sizes = record_sizes(&store, &workflows, "run").await;
        largest.push(sizes[sizes.len() - 1]);
    }
    assert!(largest[1] < largest[0] * 2, "records grew: {largest:?}");
}

#[tokio::test]
async fn a_large_answer_is_stored_once_and_a_fork_keeps_it() {
    let large = "x".repeat(300_000);
    let answer = large.clone();
    let worker = Script::new(
        move |ask| {
            Ok(if ask.node == "write" {
                answer.clone()
            } else {
                "ok".into()
            })
        },
        |_, _| true,
    );
    let store = Arc::new(MemoryRunStore::new());
    let workflows = workflows(store.clone(), worker.clone());
    let workflow = read(
        r#"write [prompt="write"]; next [prompt="next"]; last [prompt="last"]
           start -> write -> next -> last -> exit"#,
    );
    let done = workflows.run("run", &workflow, &Controls::default()).await;
    assert_eq!(done.expect("the run ends").status, RunStatus::Success);
    workflows
        .fork("run", "last", "copy")
        .await
        .expect("the run forks");
    let done = workflows.resume("copy", &Controls::default()).await;
    assert_eq!(done.expect("the copy ends").status, RunStatus::Success);

    let run = workflows.inspect("copy").await.expect("the run replays");
    let context = &run.executions[0]
        .engine
        .as_ref()
        .expect("it ran")
        .context
        .kv;
    let name = context["response.write"].as_str().expect("a name");
    let digest = name.strip_prefix("blob://sha256/").expect("a stored value");
    let digest = digest.parse().expect("a digest");
    let logs = store
        .open(&RunKey::new("copy"), Access::Read)
        .await
        .expect("the copy exists");
    let stored = logs.get_blob(digest).await.expect("readable");
    assert_eq!(stored.as_deref(), Some(large.as_bytes()));
}

#[tokio::test]
async fn two_hundred_items_fan_out_and_join() {
    let items: Vec<String> = (0..200)
        .map(|item| format!("\"src/file_{item}.rs\""))
        .collect();
    let list = format!(
        r#"{{"context_updates": {{"files": [{}]}}}}"#,
        items.join(",")
    );
    let worker = Script::new(
        move |ask| {
            Ok(if ask.node == "list" {
                list.clone()
            } else {
                "looked".into()
            })
        },
        |_, _| true,
    );
    let store = Arc::new(MemoryRunStore::new());
    let workflows = workflows(store.clone(), worker.clone());
    let workflow = read(
        r#"list [prompt="list"]; each [shape=component, for_each="context.files", max_parallel=8]
           look [prompt="look"]; join [shape=tripleoctagon, prompt="sum up"]
           start -> list -> each -> look -> join -> exit"#,
    );
    let done = workflows.run("run", &workflow, &Controls::default()).await;
    assert_eq!(done.expect("the run ends").status, RunStatus::Success);
    let asks = worker.asks.lock().expect("no test panicked").clone();
    assert_eq!(asks.len(), 202);
    let sum = &asks[201].prompt;
    assert_eq!(
        sum.matches("### look").count(),
        200,
        "every result reaches the join"
    );
    let sizes = record_sizes(&store, &workflows, "run").await;
    let total: usize = sizes.iter().sum();
    assert!(total < 20_000_000, "{total} bytes for 200 short answers");
}

/// Never finishes, and says whether it was told to stop.
#[derive(Default)]
struct Stuck {
    asked: AtomicUsize,
    dropped: Arc<AtomicBool>,
    question: Mutex<Option<CancellationToken>>,
}

struct Flag(Arc<AtomicBool>);

impl Drop for Flag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl Worker for Stuck {
    async fn ask(&self, _: Ask) -> Result<Reply, StepError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let _flag = Flag(self.dropped.clone());
        std::future::pending().await
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        std::future::pending().await
    }
}

#[async_trait]
impl Interviewer for Stuck {
    async fn reply(&self, _: InterviewRequest, cancel: CancellationToken) -> InterviewReply {
        *self.question.lock().expect("no test panicked") = Some(cancel);
        std::future::pending().await
    }
}

/// A server that shuts down, or a request that times out, drops the run.
#[tokio::test(start_paused = true)]
async fn a_dropped_run_stops_working_and_can_be_continued() {
    let store = Arc::new(MemoryRunStore::new());
    let stuck = Arc::new(Stuck::default());
    let on = |worker: Arc<dyn Worker>| Workflows {
        store: store.clone(),
        worker,
        people: stuck.clone(),
    };
    let workflow = read(r#"work [prompt="work"]; start -> work -> exit"#);
    let controls = Controls::default();
    let working = on(stuck.clone());
    let run = working.run("work", &workflow, &controls);
    assert!(
        tokio::time::timeout(Duration::from_secs(60), run)
            .await
            .is_err()
    );
    sleep(Duration::from_secs(1)).await;
    assert!(
        stuck.dropped.load(Ordering::SeqCst),
        "the model call goes on without its run"
    );
    let worker = Script::new(|_| Ok("ok".into()), |_, _| true);
    let done = on(worker)
        .run("work", &workflow, &Controls::default())
        .await;
    assert_eq!(done.expect("the run continues").status, RunStatus::Success);
    assert_eq!(stuck.asked.load(Ordering::SeqCst), 1);

    let workflow =
        read(r#"ok [shape=hexagon, label="OK?"]; start -> ok; ok -> exit [label="[Y] Yes"]"#);
    let run = working.run("ask", &workflow, &controls);
    assert!(
        tokio::time::timeout(Duration::from_secs(60), run)
            .await
            .is_err()
    );
    sleep(Duration::from_secs(1)).await;
    let question = stuck.question.lock().expect("no test panicked").take();
    let question = question.expect("the question was asked");
    assert!(question.is_cancelled(), "a person is still being asked");
}
