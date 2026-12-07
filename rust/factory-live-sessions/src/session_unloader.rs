//! Port of the orchestration in `session/session-unloader.js`: sweeping idle loaded
//! sessions, unloading released ones, and the unload steps (settle, invalidate, delete)
//! each followed by an idle re-check. The bookkeeping (idle stamps, watch counts, the
//! unloading flag) is `mastra_sessions::unloader::UnloadLedger`; effects go through
//! [`UnloadHost`].
//!
//! Differences from the JS: the identity check `byId.get(id) !== tracked` compares ids
//! (a reloaded session reuses its id); due sessions are judged in id order, not insertion
//! order; the sweep promise coalescing, the interval timer and the HTTP activity middleware
//! are host-owned; a session deleted by the host calls [`SessionUnloader::on_session_deleted`]
//! once, and an unload that deletes the session untracks it itself.

use mastra_sessions::unloader::{Due, ReleaseOutcome, UnloadLedger, UnloadTiming};

/// Effects the unloader performs. An `Err` carries the message of the JS error it replaces.
pub trait UnloadHost {
    /// `stream.isActive() || suspensions.hasPending() || run.isRunning()`.
    fn has_work(&self, session_id: &str) -> bool;
    /// `hasRunningProcess`; `Err` when the sandbox cannot be asked.
    fn runs_process(&mut self, session_id: &str) -> Result<bool, String>;
    fn settle(&mut self, session_id: &str) -> Result<(), String>;
    fn invalidate(&mut self, session_id: &str) -> Result<(), String>;
    /// `controller.deleteSession`: `Ok(true)` when the session was deleted.
    fn delete_session(&mut self, session_id: &str) -> Result<bool, String>;
    fn warn(&mut self, message: &str, session_id: &str, error: &str);
}

/// Outcome of [`SessionUnloader::unload_released`], as the JS result strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseResult {
    NotLoaded,
    Unloaded,
    Deferred,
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

/// `#runsProcess`: a sandbox that cannot be asked counts as running one.
fn runs_process(host: &mut impl UnloadHost, session_id: &str) -> bool {
    match host.runs_process(session_id) {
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

pub struct SessionUnloader {
    ledger: UnloadLedger,
    timing: UnloadTiming,
}

impl SessionUnloader {
    pub fn new(timing: UnloadTiming) -> Self {
        Self {
            ledger: UnloadLedger::new(),
            timing,
        }
    }

    /// `onSessionCreated`.
    pub fn on_session_created(&mut self, session_id: &str, now_ms: u64) {
        self.ledger.track(session_id, now_ms);
    }

    /// `onSessionDeleted`.
    pub fn on_session_deleted(&mut self, session_id: &str) {
        self.ledger.untrack(session_id);
    }

    /// A session event is activity; `agent_start` also cancels a pending release.
    pub fn on_event(&mut self, session_id: &str, event_type: &str, now_ms: u64) {
        if event_type == "agent_start" {
            self.ledger.agent_started(session_id, now_ms);
        } else {
            self.ledger.touch(session_id, now_ms);
        }
    }

    pub fn is_loaded(&self, session_id: &str) -> bool {
        self.ledger.is_loaded(session_id)
    }

    /// Activity that reaches the session without an event.
    pub fn touch(&mut self, session_id: &str, now_ms: u64) {
        self.ledger.touch(session_id, now_ms);
    }

    /// `watch`: count an open event stream until its matching [`Self::unwatch`].
    pub fn watch(&mut self, session_id: &str) {
        self.ledger.watch(session_id);
    }

    pub fn unwatch(&mut self, session_id: &str, now_ms: u64) {
        self.ledger.unwatch(session_id, now_ms);
    }

    /// `unloadReleased`: unload now when idle, otherwise on the first sweep after idle.
    pub fn unload_released(
        &mut self,
        host: &mut impl UnloadHost,
        session_id: &str,
    ) -> ReleaseResult {
        match self.ledger.release(session_id) {
            ReleaseOutcome::NotLoaded => ReleaseResult::NotLoaded,
            ReleaseOutcome::Marked { idle_since_ms } => {
                if !busy(&self.ledger, &*host, session_id) {
                    if self.unload(host, session_id, idle_since_ms) {
                        return ReleaseResult::Unloaded;
                    }
                    if !self.ledger.is_loaded(session_id) {
                        return ReleaseResult::NotLoaded;
                    }
                }
                ReleaseResult::Deferred
            }
        }
    }

    /// `sweep`: unloads every released session now idle and every session idle past the
    /// timeout. Returns how many were unloaded.
    pub fn sweep(&mut self, host: &mut impl UnloadHost, now_ms: u64) -> usize {
        let due = self
            .ledger
            .plan_sweep(now_ms, self.timing.idle_ms, |id| host.has_work(id));
        let mut unloaded = 0;
        for session in &due {
            if self.unload_due(host, session, now_ms) {
                unloaded += 1;
            }
        }
        unloaded
    }

    /// A due session whose sandbox runs a process stays loaded, its idle stamp refreshed.
    /// A released session is unloaded regardless of processes.
    fn unload_due(&mut self, host: &mut impl UnloadHost, due: &Due, now_ms: u64) -> bool {
        if !due.unload_when_idle && runs_process(host, &due.session_id) {
            self.ledger
                .defer_running(&due.session_id, due.idle_since_ms, now_ms);
            return false;
        }
        self.unload(host, &due.session_id, due.idle_since_ms)
    }

    /// `#unload`: begin only while idle, then settle, invalidate and delete with an idle
    /// re-check before each. Returns whether the session was deleted.
    fn unload(&mut self, host: &mut impl UnloadHost, session_id: &str, idle_since_ms: u64) -> bool {
        let in_use = busy(&self.ledger, &*host, session_id);
        if !self.ledger.begin_unload(session_id, idle_since_ms, in_use) {
            return false;
        }
        let outcome = self.run_unload(host, session_id, idle_since_ms);
        self.ledger.end_unload(session_id);
        match outcome {
            Ok(deleted) => {
                if deleted {
                    self.ledger.untrack(session_id);
                }
                deleted
            }
            Err(error) => {
                host.warn("Factory session unload failed", session_id, &error);
                false
            }
        }
    }

    fn run_unload(
        &self,
        host: &mut impl UnloadHost,
        session_id: &str,
        idle_since_ms: u64,
    ) -> Result<bool, String> {
        host.settle(session_id)?;
        if !self.still_idle(&*host, session_id, idle_since_ms) {
            return Ok(false);
        }
        host.invalidate(session_id)?;
        if !self.still_idle(&*host, session_id, idle_since_ms) {
            return Ok(false);
        }
        host.delete_session(session_id)
    }

    /// The `stillIdle` re-check of `#unload`: loaded, not in use, and unchanged since judged
    /// idle. The ledger's `still_idle` refuses a session already marked unloading, which an
    /// unload in progress always is, so the same facts are read here.
    fn still_idle(&self, host: &impl UnloadHost, session_id: &str, idle_since_ms: u64) -> bool {
        self.ledger.is_loaded(session_id)
            && !busy(&self.ledger, host, session_id)
            && self.ledger.last_active_ms(session_id) == Some(idle_since_ms)
    }
}
