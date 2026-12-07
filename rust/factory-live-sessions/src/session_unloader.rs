//! Port of the orchestration in `session/session-unloader.js`: sweeping idle loaded
//! sessions, unloading released ones, and the unload steps (settle, invalidate, delete)
//! each followed by an idle re-check. The bookkeeping (idle stamps, watch counts, the
//! unloading flag, the load generation) is `mastra_sessions::unloader::UnloadLedger`;
//! effects go through [`UnloadHost`], which is async, so an unload may be paused at any
//! step while the host runs other requests. Every await is followed by the same re-check
//! the JS makes, and the ledger lock is never held across an await.
//!
//! Differences from the JS: due sessions are judged in id order, not insertion order; the
//! sweep promise coalescing and the interval timer are host-owned; the activity middleware
//! is host-owned. A load is identified by its generation rather than object identity, so a
//! session deleted and loaded again under the same id is never mistaken for the old one.

use std::sync::{Mutex, MutexGuard, PoisonError};

use mastra_sessions::unloader::{Due, ReleaseOutcome, UnloadLedger, UnloadTiming};

/// Effects the unloader performs. An `Err` carries the message of the JS error it replaces.
pub trait UnloadHost: Sync {
    /// `stream.isActive() || suspensions.hasPending() || run.isRunning()`.
    fn has_work(&self, session_id: &str) -> bool;
    /// `hasRunningProcess`; `Err` when the sandbox cannot be asked.
    fn runs_process(&self, session_id: &str) -> impl Future<Output = Result<bool, String>> + Send;
    fn settle(&self, session_id: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn invalidate(&self, session_id: &str) -> impl Future<Output = Result<(), String>> + Send;
    /// `controller.deleteSession`: `Ok(true)` when the session was deleted.
    fn delete_session(&self, session_id: &str)
    -> impl Future<Output = Result<bool, String>> + Send;
    fn warn(&self, message: &str, session_id: &str, error: &str);
}

/// Outcome of [`SessionUnloader::unload_released`], as the JS result strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseResult {
    NotLoaded,
    Unloaded,
    Deferred,
}

/// Handle for one open event stream, returned by [`SessionUnloader::watch`]. Releasing it
/// twice is a no-op, as the JS release closure is.
#[derive(Debug, PartialEq, Eq)]
pub struct WatchToken {
    session_id: String,
    released: bool,
}

/// Whether a sandbox runs a process its process manager tracks (`hasRunningProcess`).
/// Only a running sandbox with a process manager is listed, since listing would start a
/// stopped one. A failed listing is `Err`, which the unloader treats as running.
pub fn holds_running_process(
    status: &str,
    has_processes: bool,
    list: impl FnOnce() -> Result<Vec<bool>, String>,
) -> Result<bool, String> {
    if status != "running" || !has_processes {
        return Ok(false);
    }
    Ok(list()?.into_iter().any(|running| running))
}

/// A session is busy when a watch token or work in flight keeps it loaded.
fn busy(ledger: &UnloadLedger, host: &impl UnloadHost, session_id: &str) -> bool {
    ledger.watchers(session_id) > 0 || host.has_work(session_id)
}

pub struct SessionUnloader {
    ledger: Mutex<UnloadLedger>,
    timing: UnloadTiming,
}

impl SessionUnloader {
    pub fn new(timing: UnloadTiming) -> Self {
        Self {
            ledger: Mutex::new(UnloadLedger::new()),
            timing,
        }
    }

    fn ledger(&self) -> MutexGuard<'_, UnloadLedger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `onSessionCreated`. Returns the generation of the load, which the deletion callback
    /// names so a late callback for a replaced session cannot untrack its successor.
    pub fn on_session_created(&self, session_id: &str, now_ms: u64) -> u64 {
        self.ledger().track(session_id, now_ms)
    }

    /// `onSessionDeleted` for the load `generation` (`#untrack`: only the tracked session is
    /// removed; a reloaded session under the same id is left loaded).
    pub fn on_session_deleted(&self, session_id: &str, generation: u64) {
        self.ledger().untrack_generation(session_id, generation);
    }

    /// The generation of the load currently tracked for `session_id`.
    pub fn generation(&self, session_id: &str) -> Option<u64> {
        self.ledger().generation(session_id)
    }

    /// A session event is activity; `agent_start` also cancels a pending release.
    pub fn on_event(&self, session_id: &str, event_type: &str, now_ms: u64) {
        let mut ledger = self.ledger();
        if event_type == "agent_start" {
            ledger.agent_started(session_id, now_ms);
        } else {
            ledger.touch(session_id, now_ms);
        }
    }

    pub fn is_loaded(&self, session_id: &str) -> bool {
        self.ledger().is_loaded(session_id)
    }

    /// Activity that reaches the session without an event.
    pub fn touch(&self, session_id: &str, now_ms: u64) {
        self.ledger().touch(session_id, now_ms);
    }

    /// `watch`: count an open event stream until the returned token is released.
    pub fn watch(&self, session_id: &str) -> WatchToken {
        self.ledger().watch(session_id);
        WatchToken {
            session_id: session_id.to_owned(),
            released: false,
        }
    }

    /// Release a [`WatchToken`]. Only the first release counts.
    pub fn unwatch(&self, token: &mut WatchToken, now_ms: u64) {
        if !token.released {
            token.released = true;
            self.ledger().unwatch(&token.session_id, now_ms);
        }
    }

    /// `unloadReleased`: unload now when idle, otherwise on the first sweep after idle.
    pub async fn unload_released(&self, host: &impl UnloadHost, session_id: &str) -> ReleaseResult {
        let outcome = self.ledger().release(session_id);
        let ReleaseOutcome::Marked {
            generation,
            idle_since_ms,
        } = outcome
        else {
            return ReleaseResult::NotLoaded;
        };
        let in_use = busy(&self.ledger(), host, session_id);
        if !in_use {
            if self
                .unload(host, session_id, generation, idle_since_ms)
                .await
            {
                return ReleaseResult::Unloaded;
            }
            if self.ledger().generation(session_id) != Some(generation) {
                return ReleaseResult::NotLoaded;
            }
        }
        ReleaseResult::Deferred
    }

    /// `sweep`: unloads every released session now idle and every session idle past the
    /// timeout. Returns how many were unloaded. `clock` is read at the start and again after
    /// each process probe, as the JS reads `now()` there.
    pub async fn sweep(&self, host: &impl UnloadHost, clock: &impl Fn() -> u64) -> usize {
        let now = clock();
        let due = self
            .ledger()
            .plan_sweep(now, self.timing.idle_ms, |id| host.has_work(id));
        let mut unloaded = 0;
        for entry in &due {
            if self.unload_due(host, clock, entry).await {
                unloaded += 1;
            }
        }
        unloaded
    }

    /// Whether a due session is marked for unload, read at the time of the call. A load that
    /// was replaced since the sweep judged it keeps the flag it had then.
    fn release_pending(&self, due: &Due) -> bool {
        let ledger = self.ledger();
        if ledger.generation(&due.session_id) == Some(due.generation) {
            ledger.unload_when_idle(&due.session_id, due.generation)
        } else {
            due.unload_when_idle
        }
    }

    /// A due session whose sandbox runs a process stays loaded, its idle stamp refreshed.
    /// A released session is unloaded regardless of processes.
    async fn unload_due(
        &self,
        host: &impl UnloadHost,
        clock: &impl Fn() -> u64,
        due: &Due,
    ) -> bool {
        if !self.release_pending(due) && self.runs_process(host, &due.session_id).await {
            self.ledger().defer_running(
                &due.session_id,
                due.generation,
                due.idle_since_ms,
                clock(),
            );
            return false;
        }
        self.unload(host, &due.session_id, due.generation, due.idle_since_ms)
            .await
    }

    /// `#runsProcess`: a sandbox that cannot be asked counts as running one.
    async fn runs_process(&self, host: &impl UnloadHost, session_id: &str) -> bool {
        match host.runs_process(session_id).await {
            Ok(running) => running,
            Err(error) => {
                host.warn(
                    "Factory session kept loaded: its sandbox processes could not be listed",
                    session_id,
                    &error,
                );
                true
            }
        }
    }

    /// `#unload`: begin only while idle, then settle, invalidate and delete with an idle
    /// re-check before each. Returns whether the session was deleted.
    async fn unload(
        &self,
        host: &impl UnloadHost,
        session_id: &str,
        generation: u64,
        idle_since_ms: u64,
    ) -> bool {
        let began = {
            let mut ledger = self.ledger();
            let in_use = busy(&ledger, host, session_id);
            ledger.begin_unload(session_id, generation, idle_since_ms, in_use)
        };
        if !began {
            return false;
        }
        let outcome = self
            .run_unload(host, session_id, generation, idle_since_ms)
            .await;
        let mut ledger = self.ledger();
        ledger.end_unload(session_id, generation);
        match outcome {
            Ok(deleted) => {
                if deleted {
                    ledger.untrack_generation(session_id, generation);
                }
                deleted
            }
            Err(error) => {
                drop(ledger);
                host.warn("Factory session unload failed", session_id, &error);
                false
            }
        }
    }

    async fn run_unload(
        &self,
        host: &impl UnloadHost,
        session_id: &str,
        generation: u64,
        idle_since_ms: u64,
    ) -> Result<bool, String> {
        host.settle(session_id).await?;
        if !self.still_idle(host, session_id, generation, idle_since_ms) {
            return Ok(false);
        }
        host.invalidate(session_id).await?;
        if !self.still_idle(host, session_id, generation, idle_since_ms) {
            return Ok(false);
        }
        host.delete_session(session_id).await
    }

    /// The `stillIdle` re-check of `#unload`: this load is still current, unchanged since
    /// judged idle, and not in use.
    fn still_idle(
        &self,
        host: &impl UnloadHost,
        session_id: &str,
        generation: u64,
        idle_since_ms: u64,
    ) -> bool {
        let ledger = self.ledger();
        ledger.is_current(session_id, generation, idle_since_ms) && !busy(&ledger, host, session_id)
    }
}
