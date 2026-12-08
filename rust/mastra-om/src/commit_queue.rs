//! Per-key FIFO commit queue: `runOMCommit` in the shipped `@mastra/memory` dist
//! (`src-CHDmfrJu.js`, `commit-queue.ts`, dist 32998-33065). Ops on one key run one at a time;
//! reflection-priority ops go first among those still waiting; an op that settles, by success or
//! failure, hands its key to the next waiting op.
//!
//! This is a synchronous state machine: `enqueue` and `finish` return the op that now holds its
//! key, and the caller runs it. Not ported: the 60 s stall release (needs a timer), the abort
//! signal, and the re-entrant enqueue guard (needs per-task context). The replay does not use them.

use std::collections::{HashMap, VecDeque};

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
}

/// The result of `enqueue`: the op's token, and the op itself when its key was idle.
#[derive(Debug, PartialEq, Eq)]
pub struct Enqueued<T> {
    pub token: u64,
    pub started: Option<Started<T>>,
}

#[derive(Debug)]
struct KeyQueue<T> {
    running: Option<u64>,
    reflection: VecDeque<(u64, T)>,
    normal: VecDeque<(u64, T)>,
}

/// The `queues` map of `runOMCommit`: an entry exists only while its key has a running or a
/// waiting op.
#[derive(Debug)]
pub struct CommitQueue<T> {
    next_token: u64,
    queues: HashMap<String, KeyQueue<T>>,
}

impl<T> Default for CommitQueue<T> {
    fn default() -> Self {
        Self {
            next_token: 0,
            queues: HashMap::new(),
        }
    }
}

impl<T> CommitQueue<T> {
    /// Queue `payload` behind the ops on `key`. It starts at once when the key is idle.
    pub fn enqueue(&mut self, key: &str, priority: Priority, payload: T) -> Enqueued<T> {
        self.next_token += 1;
        let token = self.next_token;
        let queue = self
            .queues
            .entry(key.to_owned())
            .or_insert_with(|| KeyQueue {
                running: None,
                reflection: VecDeque::new(),
                normal: VecDeque::new(),
            });
        match priority {
            Priority::Reflection => queue.reflection.push_back((token, payload)),
            Priority::Normal => queue.normal.push_back((token, payload)),
        }
        let idle = queue.running.is_none();
        let started = if idle { self.run_next(key) } else { None };
        Enqueued { token, started }
    }

    /// Op `token` on `key` has settled: release the key and start the next waiting op. A token
    /// that does not hold the key is ignored, as the dist's `released` flag ignores a second
    /// release.
    pub fn finish(&mut self, key: &str, token: u64) -> Option<Started<T>> {
        let queue = self.queues.get_mut(key)?;
        if queue.running != Some(token) {
            return None;
        }
        queue.running = None;
        self.run_next(key)
    }

    fn run_next(&mut self, key: &str) -> Option<Started<T>> {
        let queue = self.queues.get_mut(key)?;
        match queue
            .reflection
            .pop_front()
            .or_else(|| queue.normal.pop_front())
        {
            None => {
                self.queues.remove(key);
                None
            }
            Some((token, payload)) => {
                queue.running = Some(token);
                Some(Started {
                    key: key.to_owned(),
                    token,
                    payload,
                })
            }
        }
    }
}
