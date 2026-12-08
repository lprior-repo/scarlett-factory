//! Per-key commit queue: `runOMCommit` in the shipped `@mastra/memory` dist (`src-CHDmfrJu.js`,
//! `commit-queue.ts`, dist 32995-33085). Ops on one key run one at a time; reflection-priority ops
//! go first among those still waiting; an op that settles, by success or failure, hands its key to
//! the next waiting op. A running op that has not settled within `STALL_MS` releases its key.
//! An enqueue from an op that holds the key (directly or through nested ops) is rejected. An abort
//! rejects a queued op at once; an op that has started is not affected.
//!
//! This is a synchronous state machine. `enqueue` and `finish` return the op that now holds its
//! key, and the caller runs it. `advance` is the stall clock: the caller moves it forward and runs
//! each op it returns. The caller carries the `Held` map of each op, as the dist's AsyncLocalStorage.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

/// `OM_COMMIT_STALL_MS`: how long an op may hold its key before later ops stop waiting for it.
pub const STALL_MS: u64 = 60_000;

/// The keys an op holds: key to the token that holds it (`heldKeys` in the dist).
pub type Held = HashMap<String, u64>;

/// `runOMCommit`'s `abortSignal`. Clones share one signal; the first `abort` sets its reason.
#[derive(Clone, Debug, Default)]
pub struct AbortSignal(Arc<OnceLock<String>>);

impl AbortSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Aborts with `reason`, the error a rejected caller receives. A later abort keeps the first.
    pub fn abort(&self, reason: &str) {
        let _ = self.0.set(reason.to_owned());
    }

    /// The reason the signal was aborted with, once it is aborted.
    pub fn reason(&self) -> Option<String> {
        self.0.get().cloned()
    }
}

/// `runOMCommit`'s `priority` option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Normal,
    Reflection,
}

/// An op that now holds its key. The caller runs it, then reports its settle with `finish`.
#[derive(Debug, PartialEq, Eq)]
pub struct Started<T> {
    pub key: String,
    pub token: u64,
    pub payload: T,
    /// The keys this op holds: its enqueuer's, plus `key`.
    pub held: Held,
}

/// The result of `enqueue`: the op's token, and the op itself when its key was idle.
#[derive(Debug, PartialEq, Eq)]
pub struct Enqueued<T> {
    pub token: u64,
    pub started: Option<Started<T>>,
}

/// Why `enqueue` refused an op: the dist's re-entrant rejection, or an already-aborted signal.
#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    Reentrant { key: String },
    Aborted { reason: String },
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reentrant { key } => write!(
                f,
                "Re-entrant observational memory commit on \"{key}\": an op cannot enqueue on the key it holds."
            ),
            Self::Aborted { reason } => f.write_str(reason),
        }
    }
}

impl std::error::Error for Rejected {}

#[derive(Debug)]
struct Waiting<T> {
    token: u64,
    held: Held,
    payload: T,
}

#[derive(Debug)]
struct Running {
    token: u64,
    /// The stall timer's fire time on the queue clock, and its creation order (ties fire in order).
    deadline: u64,
    seq: u64,
}

#[derive(Debug)]
struct KeyQueue<T> {
    running: Option<Running>,
    reflection: VecDeque<Waiting<T>>,
    normal: VecDeque<Waiting<T>>,
}

/// The `queues` map of `runOMCommit`: an entry exists only while its key has a running or a
/// waiting op.
#[derive(Debug)]
pub struct CommitQueue<T> {
    next_token: u64,
    next_seq: u64,
    now: u64,
    queues: HashMap<String, KeyQueue<T>>,
}

impl<T> Default for CommitQueue<T> {
    fn default() -> Self {
        Self {
            next_token: 0,
            next_seq: 0,
            now: 0,
            queues: HashMap::new(),
        }
    }
}

impl<T> CommitQueue<T> {
    /// `runOMCommit(key, op, { priority, abortSignal })` with `held` as the enqueuer's held keys.
    /// It starts at once when the key is idle.
    pub fn enqueue(
        &mut self,
        key: &str,
        priority: Priority,
        payload: T,
        held: &Held,
        signal: Option<&AbortSignal>,
    ) -> Result<Enqueued<T>, Rejected> {
        if held
            .get(key)
            .is_some_and(|token| self.running_token(key) == Some(*token))
        {
            return Err(Rejected::Reentrant {
                key: key.to_owned(),
            });
        }
        if let Some(reason) = signal.and_then(AbortSignal::reason) {
            return Err(Rejected::Aborted { reason });
        }
        self.next_token += 1;
        let token = self.next_token;
        let waiting = Waiting {
            token,
            held: held.clone(),
            payload,
        };
        let queue = self
            .queues
            .entry(key.to_owned())
            .or_insert_with(|| KeyQueue {
                running: None,
                reflection: VecDeque::new(),
                normal: VecDeque::new(),
            });
        match priority {
            Priority::Reflection => queue.reflection.push_back(waiting),
            Priority::Normal => queue.normal.push_back(waiting),
        }
        let idle = queue.running.is_none();
        let started = if idle { self.run_next(key) } else { None };
        Ok(Enqueued { token, started })
    }

    /// Op `token` on `key` has settled: release the key and start the next waiting op. A token
    /// that does not hold the key is ignored: a stalled op's late settle does nothing.
    pub fn finish(&mut self, key: &str, token: u64) -> Option<Started<T>> {
        let queue = self.queues.get_mut(key)?;
        if queue.running.as_ref().map(|r| r.token) != Some(token) {
            return None;
        }
        queue.running = None;
        self.run_next(key)
    }

    /// The op `token` is still queued (not started) on `key`: remove it and report `true`. The
    /// caller rejects it with the abort reason. A started op returns `false`.
    pub fn abort_queued(&mut self, key: &str, token: u64) -> bool {
        let Some(queue) = self.queues.get_mut(key) else {
            return false;
        };
        let before = queue.reflection.len() + queue.normal.len();
        queue.reflection.retain(|w| w.token != token);
        queue.normal.retain(|w| w.token != token);
        before != queue.reflection.len() + queue.normal.len()
    }

    /// Moves the stall clock forward by `ms`. Each running op whose stall timer fires releases its
    /// key, in deadline order; returns the ops that now hold their keys.
    pub fn advance(&mut self, ms: u64) -> Vec<Started<T>> {
        let target = self.now + ms;
        let mut started = Vec::new();
        while let Some((key, deadline)) = self.next_stall(target) {
            self.now = deadline;
            if let Some(queue) = self.queues.get_mut(&key) {
                queue.running = None;
            }
            started.extend(self.run_next(&key));
        }
        self.now = target;
        started
    }

    fn running_token(&self, key: &str) -> Option<u64> {
        self.queues.get(key)?.running.as_ref().map(|r| r.token)
    }

    fn next_stall(&self, target: u64) -> Option<(String, u64)> {
        self.queues
            .iter()
            .filter_map(|(key, queue)| queue.running.as_ref().map(|r| (r, key)))
            .filter(|(r, _)| r.deadline <= target)
            .min_by_key(|(r, _)| (r.deadline, r.seq))
            .map(|(r, key)| (key.clone(), r.deadline))
    }

    fn run_next(&mut self, key: &str) -> Option<Started<T>> {
        let queue = self.queues.get_mut(key)?;
        let Some(next) = queue
            .reflection
            .pop_front()
            .or_else(|| queue.normal.pop_front())
        else {
            self.queues.remove(key);
            return None;
        };
        self.next_seq += 1;
        queue.running = Some(Running {
            token: next.token,
            deadline: self.now + STALL_MS,
            seq: self.next_seq,
        });
        let mut held = next.held;
        held.insert(key.to_owned(), next.token);
        Some(Started {
            key: key.to_owned(),
            token: next.token,
            payload: next.payload,
            held,
        })
    }
}
