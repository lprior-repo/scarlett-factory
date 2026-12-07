//! Port of the bookkeeping in `session/session-unloader.js`: which loaded
//! sessions are in use, which are due to unload, and whether an unload still
//! holds after an await. Settling, invalidation, sandbox probes and
//! `controller.deleteSession` are performed by the caller between these steps.

use std::collections::{BTreeMap, HashMap};

pub const DEFAULT_IDLE_SESSION_UNLOAD_MS: f64 = 18e5;
pub const DEFAULT_IDLE_SESSION_SWEEP_INTERVAL_MS: f64 = 6e4;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    last_active_ms: u64,
    watchers: u32,
    unload_when_idle: bool,
    unloading: bool,
}

/// A session the sweep wants to unload, with the activity stamp it was judged by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub session_id: String,
    pub idle_since_ms: u64,
    pub unload_when_idle: bool,
}

/// Outcome of [`UnloadLedger::release`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    NotLoaded,
    /// Marked for unload on the first idle sweep; caller may unload now if not in use.
    Marked {
        idle_since_ms: u64,
    },
}

/// Validated timing, kept as the fractional milliseconds the JS options carry.
/// `idle_ms` may be zero (release-only sweeping); the sweep interval must be positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnloadTiming {
    pub idle_ms: f64,
    pub sweep_interval_ms: f64,
}

impl Default for UnloadTiming {
    fn default() -> Self {
        Self {
            idle_ms: DEFAULT_IDLE_SESSION_UNLOAD_MS,
            sweep_interval_ms: DEFAULT_IDLE_SESSION_SWEEP_INTERVAL_MS,
        }
    }
}

impl UnloadTiming {
    /// Mirrors the JS constructor's checks; `Err` carries the JS message text.
    pub fn new(idle_ms: f64, sweep_interval_ms: f64) -> Result<Self, String> {
        if !idle_ms.is_finite() || idle_ms < 0.0 {
            return Err(format!(
                "idleSessionUnload.idleMs must be a non-negative number of milliseconds, got {}",
                js_number(idle_ms)
            ));
        }
        if !sweep_interval_ms.is_finite() || sweep_interval_ms <= 0.0 {
            return Err(format!(
                "idleSessionUnload.sweepIntervalMs must be a positive number of milliseconds, got {}",
                js_number(sweep_interval_ms)
            ));
        }
        Ok(Self {
            idle_ms,
            sweep_interval_ms,
        })
    }
}

/// Formats a number as JavaScript's `String(n)` does for the values a
/// validation message can carry: `Infinity`, `NaN`, no sign on zero, and
/// exponent form (`1e+21`, `1e-7`) outside the range JS prints in decimal.
fn js_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if n == 0.0 {
        return "0".to_owned();
    }
    let magnitude = n.abs();
    if !(1e-6..1e21).contains(&magnitude) {
        let exp = format!("{n:e}");
        return match exp.split_once('e') {
            Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                format!("{mantissa}e+{exponent}")
            }
            _ => exp,
        };
    }
    format!("{n}")
}

#[derive(Debug, Default)]
pub struct UnloadLedger {
    by_id: HashMap<String, Tracked>,
    pending_watchers: BTreeMap<String, u32>,
}

impl UnloadLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// `onSessionCreated`: start tracking, adopting any stream opened before load.
    pub fn track(&mut self, session_id: &str, now_ms: u64) {
        let watchers = self.pending_watchers.remove(session_id).unwrap_or(0);
        self.by_id.insert(
            session_id.to_owned(),
            Tracked {
                last_active_ms: now_ms,
                watchers,
                unload_when_idle: false,
                unloading: false,
            },
        );
    }

    /// `onSessionDeleted`: stop tracking; open streams are kept as pending.
    pub fn untrack(&mut self, session_id: &str) {
        if let Some(tracked) = self.by_id.remove(session_id)
            && tracked.watchers > 0
        {
            self.pending_watchers
                .insert(session_id.to_owned(), tracked.watchers);
        }
    }

    pub fn is_loaded(&self, session_id: &str) -> bool {
        self.by_id.contains_key(session_id)
    }

    /// Request activity that reaches the session without an event.
    pub fn touch(&mut self, session_id: &str, now_ms: u64) {
        if let Some(t) = self.by_id.get_mut(session_id) {
            t.last_active_ms = now_ms;
        }
    }

    /// A `agent_start` event cancels a pending idle-release.
    pub fn agent_started(&mut self, session_id: &str, now_ms: u64) {
        if let Some(t) = self.by_id.get_mut(session_id) {
            t.last_active_ms = now_ms;
            t.unload_when_idle = false;
        }
    }

    /// Open an event stream on the session. Returns a token for `unwatch`.
    pub fn watch(&mut self, session_id: &str) {
        match self.by_id.get_mut(session_id) {
            Some(t) => t.watchers += 1,
            None => {
                *self
                    .pending_watchers
                    .entry(session_id.to_owned())
                    .or_insert(0) += 1
            }
        }
    }

    /// Close one stream counted by `watch`.
    pub fn unwatch(&mut self, session_id: &str, now_ms: u64) {
        if let Some(t) = self.by_id.get_mut(session_id)
            && t.watchers > 0
        {
            t.watchers -= 1;
            t.last_active_ms = now_ms;
            return;
        }
        if let Some(pending) = self.pending_watchers.get_mut(session_id) {
            *pending -= 1;
            if *pending == 0 {
                self.pending_watchers.remove(session_id);
            }
        }
    }

    /// `unloadReleased`: mark for unload once idle.
    pub fn release(&mut self, session_id: &str) -> ReleaseOutcome {
        match self.by_id.get_mut(session_id) {
            None => ReleaseOutcome::NotLoaded,
            Some(t) => {
                t.unload_when_idle = true;
                ReleaseOutcome::Marked {
                    idle_since_ms: t.last_active_ms,
                }
            }
        }
    }

    /// One sweep's judgement. `in_use` reports streams or in-flight work the
    /// caller knows about (`stream.isActive() || holdsWork`); in-use sessions
    /// have their activity stamp refreshed. Due sessions come back sorted by id
    /// (the JS sweep iterates insertion order, which callers must not rely on).
    pub fn plan_sweep(
        &mut self,
        now_ms: u64,
        idle_ms: f64,
        in_use: impl Fn(&str) -> bool,
    ) -> Vec<Due> {
        let mut due = Vec::new();
        let mut ids: Vec<String> = self.by_id.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let in_use_now = in_use(&id) || self.watchers(&id) > 0;
            let Some(t) = self.by_id.get_mut(&id) else {
                continue;
            };
            if t.unloading {
                continue;
            }
            if in_use_now {
                t.last_active_ms = now_ms;
                continue;
            }
            let idle_for = now_ms.saturating_sub(t.last_active_ms);
            if t.unload_when_idle || (idle_ms > 0.0 && idle_for as f64 >= idle_ms) {
                due.push(Due {
                    session_id: id,
                    idle_since_ms: t.last_active_ms,
                    unload_when_idle: t.unload_when_idle,
                });
            }
        }
        due
    }

    /// A due session whose sandbox still runs a process: keep it loaded and
    /// refresh its idle stamp if nothing else touched it.
    pub fn defer_running(&mut self, session_id: &str, idle_since_ms: u64, now_ms: u64) {
        if let Some(t) = self.by_id.get_mut(session_id)
            && t.last_active_ms == idle_since_ms
        {
            t.last_active_ms = now_ms;
        }
    }

    /// `#unload` precondition, checked before settling and again after each await:
    /// tracked, not already unloading, not in use, and unchanged since judged idle.
    pub fn still_idle(&self, session_id: &str, idle_since_ms: u64, in_use: bool) -> bool {
        !in_use
            && self
                .by_id
                .get(session_id)
                .is_some_and(|t| !t.unloading && t.last_active_ms == idle_since_ms)
    }

    /// Begin an unload. `false` when the session is no longer idle or already unloading.
    pub fn begin_unload(&mut self, session_id: &str, idle_since_ms: u64, in_use: bool) -> bool {
        if !self.still_idle(session_id, idle_since_ms, in_use) {
            return false;
        }
        if let Some(t) = self.by_id.get_mut(session_id) {
            t.unloading = true;
        }
        true
    }

    /// End an unload attempt (success or failure). Success is followed by `untrack`
    /// from the controller's deleted notification.
    pub fn end_unload(&mut self, session_id: &str) {
        if let Some(t) = self.by_id.get_mut(session_id) {
            t.unloading = false;
        }
    }

    /// Open streams counted on a loaded session; `0` when not loaded.
    pub fn watchers(&self, session_id: &str) -> u32 {
        self.by_id.get(session_id).map_or(0, |t| t.watchers)
    }

    /// Activity stamp of a loaded session, as the `now_ms` last given to `track`, `touch` or `unwatch`.
    pub fn last_active_ms(&self, session_id: &str) -> Option<u64> {
        self.by_id.get(session_id).map(|t| t.last_active_ms)
    }
}
