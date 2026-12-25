//! A scripted worker, and a store that can fail partway through a run.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use execution::InvocationId;
use frontend_attractor::kinds::GOAL_CHECK_NODE;
use scarlett_workflow::store::{
    Access, Digest, LogId, Record, RunKey, RunLogs, RunStore, StoreError,
};
use scarlett_workflow::{
    Ask, Check, InterviewReply, InterviewRequest, Interviewer, Reply, Report, RunInspection,
    StepError, Worker,
};
use tokio_util::sync::CancellationToken;

type Answer = dyn Fn(&Ask) -> Result<String, StepError> + Send + Sync;
type Verdict = dyn Fn(&str, &Check) -> bool + Send + Sync;

/// Answers from two functions and remembers every call it was paid for.
pub struct Script {
    pub asks: Mutex<Vec<Ask>>,
    answers: Mutex<HashMap<String, Reply>>,
    answer: Box<Answer>,
    verdict: Box<Verdict>,
}

impl Script {
    pub fn new(
        answer: impl Fn(&Ask) -> Result<String, StepError> + Send + Sync + 'static,
        verdict: impl Fn(&str, &Check) -> bool + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            asks: Mutex::default(),
            answers: Mutex::default(),
            answer: Box::new(answer),
            verdict: Box::new(verdict),
        })
    }

    pub fn models(&self) -> Vec<String> {
        let asks = self.asks.lock().unwrap_or_else(PoisonError::into_inner);
        asks.iter().filter_map(|ask| ask.model.clone()).collect()
    }
}

#[async_trait]
impl Worker for Script {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        let mut answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reply) = answers.get(&ask.key) {
            return Ok(reply.clone());
        }
        let text = (self.answer)(&ask)?;
        let reply = Reply {
            text,
            files: Vec::new(),
        };
        answers.insert(ask.key.clone(), reply.clone());
        self.asks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(ask);
        Ok(reply)
    }

    async fn check(&self, _: &str, check: Check) -> Result<Report, StepError> {
        let author = self
            .asks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .map_or_else(String::new, |ask| ask.node.clone());
        let passed = (self.verdict)(&author, &check);
        let output = if passed {
            "ok".to_owned()
        } else {
            format!("{author}: 1 test failed")
        };
        Ok(Report { passed, output })
    }
}

/// Gives the same answer to every question, or refuses when it has none.
pub struct Person(pub Option<&'static str>);

#[async_trait]
impl Interviewer for Person {
    async fn reply(&self, request: InterviewRequest, cancel: CancellationToken) -> InterviewReply {
        let Some(choice) = self.0 else {
            cancel.cancelled().await;
            return InterviewReply::Cancelled;
        };
        let question = request.question;
        InterviewReply::Answered(steps::Answer::choice(choice).for_question(&question.id))
    }
}

/// Fails every write after the first `left`.
pub struct Crashes {
    pub inner: Arc<dyn RunStore>,
    pub left: Arc<AtomicUsize>,
}

struct CrashingLogs {
    inner: Arc<dyn RunLogs>,
    left: Arc<AtomicUsize>,
}

impl CrashingLogs {
    fn spend(&self) -> Result<(), StoreError> {
        self.left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .map(drop)
            .map_err(|_| StoreError::backend("test", "write", std::io::Error::other("crashed")))
    }
}

#[async_trait]
impl RunStore for Crashes {
    async fn open(&self, key: &RunKey, access: Access) -> Result<Arc<dyn RunLogs>, StoreError> {
        Ok(Arc::new(CrashingLogs {
            inner: self.inner.open(key, access).await?,
            left: self.left.clone(),
        }))
    }
}

#[async_trait]
impl RunLogs for CrashingLogs {
    fn locator(&self) -> String {
        self.inner.locator()
    }

    async fn append(&self, log: &LogId, records: &[Record]) -> Result<(), StoreError> {
        for record in records {
            self.spend()?;
            self.inner.append(log, std::slice::from_ref(record)).await?;
        }
        Ok(())
    }

    async fn read(&self, log: &LogId) -> Result<Vec<Record>, StoreError> {
        self.inner.read(log).await
    }

    async fn put_blob(&self, bytes: &[u8]) -> Result<Digest, StoreError> {
        self.spend()?;
        self.inner.put_blob(bytes).await
    }

    async fn get_blob(&self, digest: Digest) -> Result<Option<Vec<u8>>, StoreError> {
        self.inner.get_blob(digest).await
    }
}

/// One step a run took, in Fabro's words.
pub type Visit = (String, String);

/// Every step the run took, in order. Parallel branches are listed in branch
/// order, whichever finished first. As in Petri's own Fabro comparison.
pub fn path(run: &RunInspection) -> Vec<Visit> {
    let mut path = Vec::new();
    follow(run, run.root.invocation, &mut path);
    path
}

fn follow(run: &RunInspection, invocation: InvocationId, path: &mut Vec<Visit>) {
    let executions = run
        .executions
        .iter()
        .filter(|execution| execution.invocation == invocation);
    for execution in executions {
        let Some(engine) = &execution.engine else {
            continue;
        };
        let mut branches = Vec::new();
        for step in &engine.history {
            let branch = run.invocations.iter().find_map(|child| {
                let parent = child.parent.as_ref()?;
                let same = parent.execution == execution.execution && parent.firing == step.firing;
                let index = parent.slot.strip_prefix("branch:")?.split(':').nth(1)?;
                same.then(|| (index.parse::<u64>().ok(), child.invocation))
            });
            if let Some(branch) = branch {
                branches.push(branch);
                continue;
            }
            finish_branches(run, &mut branches, path);
            if step.node == GOAL_CHECK_NODE {
                continue;
            }
            let outcome = step.output["outcome"]
                .as_str()
                .unwrap_or(match step.status {
                    "success" => "succeeded",
                    other => other,
                });
            path.push((step.node.to_string(), outcome.to_owned()));
        }
        finish_branches(run, &mut branches, path);
    }
}

fn finish_branches(
    run: &RunInspection,
    branches: &mut Vec<(Option<u64>, InvocationId)>,
    path: &mut Vec<Visit>,
) {
    branches.sort_unstable();
    for (_, child) in branches.drain(..) {
        follow(run, child, path);
    }
}
