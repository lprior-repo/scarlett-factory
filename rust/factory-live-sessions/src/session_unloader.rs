use std::sync::{Mutex, MutexGuard, PoisonError};

use mastra_sessions::unloader::{Due, ReleaseOutcome, UnloadLedger, UnloadTiming};

pub trait UnloadHost: Sync {
    fn has_work(&self, session_id: &str) -> bool;
    fn runs_process(&self, session_id: &str) -> impl Future<Output = Result<bool, String>> + Send;
    fn settle(&self, session_id: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn invalidate(&self, session_id: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn delete_session(&self, session_id: &str)
    -> impl Future<Output = Result<bool, String>> + Send;
    fn warn(&self, message: &str, session_id: &str, error: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseResult {
    NotLoaded,
    Unloaded,
    Deferred,
}

#[derive(Debug, PartialEq, Eq)]
pub struct WatchToken {
    session_id: String,
    released: bool,
}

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

    pub fn on_session_created(&self, session_id: &str, now_ms: u64) -> u64 {
        self.ledger().track(session_id, now_ms)
    }

    pub fn on_session_deleted(&self, session_id: &str, generation: u64) {
        self.ledger().untrack_generation(session_id, generation);
    }

    pub fn generation(&self, session_id: &str) -> Option<u64> {
        self.ledger().generation(session_id)
    }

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

    pub fn touch(&self, session_id: &str, now_ms: u64) {
        self.ledger().touch(session_id, now_ms);
    }

    pub fn watch(&self, session_id: &str) -> WatchToken {
        self.ledger().watch(session_id);
        WatchToken {
            session_id: session_id.to_owned(),
            released: false,
        }
    }

    pub fn unwatch(&self, token: &mut WatchToken, now_ms: u64) {
        if !token.released {
            token.released = true;
            self.ledger().unwatch(&token.session_id, now_ms);
        }
    }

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

    fn release_pending(&self, due: &Due) -> bool {
        let ledger = self.ledger();
        if ledger.generation(&due.session_id) == Some(due.generation) {
            ledger.unload_when_idle(&due.session_id, due.generation)
        } else {
            due.unload_when_idle
        }
    }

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
