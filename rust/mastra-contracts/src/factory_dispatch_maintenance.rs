//! Maintenance passes of the Factory decision dispatcher (`rules/dispatcher.js`): the stale-binding
//! sweep's cadence and keep predicate, and the throttle that spaces tool-result reconciles. Ported
//! from `#maybeSweepStaleBindings`, `#worksOpenCard`, `#maybeReconcileToolResults`.
//!
//! The sweep's store call (`revokeStaleRunBindings`) and the card and session reads are left to the
//! caller: this module decides from their results. Card and session reads that fail are passed in as
//! [`Unreadable`], which the original handles as "keep" (card) or "do not keep" (session).

pub const STALE_BINDING_SWEEP_INTERVAL_MS: i64 = 600_000;
pub const STALE_BINDING_TTL_MS: i64 = 86_400_000;
pub const RECONCILE_INTERVAL_MS: i64 = 30_000;

/// A read the original dispatcher could not complete (its `catch` branch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// Sweep cadence. The first cycle only arms the clock; later cycles sweep once `interval_ms` has
/// elapsed since the last sweep. The clock moves even when the sweep's store call later fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepClock {
    last_ms: Option<i64>,
}

impl SweepClock {
    /// Returns the `olderThan` cutoff (`now - ttl`) when this cycle should sweep.
    pub fn tick(&mut self, now_ms: i64, interval_ms: i64, ttl_ms: i64) -> Option<i64> {
        let Some(last) = self.last_ms else {
            self.last_ms = Some(now_ms);
            return None;
        };
        if now_ms - last < interval_ms {
            return None;
        }
        self.last_ms = Some(now_ms);
        Some(now_ms - ttl_ms)
    }
}

/// The runner a working phase declares. `Absent` is a phase with no `runner` object, which the
/// original reads as a `TypeError` once the phase is working.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner<'a> {
    Absent,
    Present { context: Option<&'a str> },
}

/// The phase a work item sits in, when its board has one at the item's stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase<'a> {
    Working { runner: Runner<'a> },
    Other,
}

/// The work item facts `#worksOpenCard` reads: its stage count and the phase at its first stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardFacts<'a> {
    pub stage_count: usize,
    pub phase: Option<Phase<'a>>,
}

/// `#worksOpenCard`. `card` is `None` when the work item does not exist.
pub fn works_open_card(card: Option<CardFacts<'_>>, role: &str) -> Result<bool, Unreadable> {
    let Some(card) = card else {
        return Ok(false);
    };
    if card.stage_count != 1 {
        return Ok(false);
    }
    match card.phase {
        Some(Phase::Working {
            runner: Runner::Absent,
        }) => Err(Unreadable),
        Some(Phase::Working {
            runner: Runner::Present { context },
        }) => Ok(context == Some(role)),
        Some(Phase::Other) | None => Ok(false),
    }
}

/// The binding's session as the controller reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionFacts<'a> {
    Present {
        thread_id: &'a str,
        pending: bool,
        running: bool,
    },
}

/// `sessionHoldsWork`: a pending suspension or a running run.
fn session_holds_work(pending: bool, running: bool) -> bool {
    pending || running
}

/// The keep predicate of the stale-binding sweep. A binding whose card works, or whose card read
/// fails, is kept without reading its session. Otherwise it is kept only when its session still
/// exists on the binding's thread and holds work; a failed session read does not keep it.
pub fn keep_binding<'s>(
    binding_thread_id: &str,
    card: impl FnOnce() -> Result<bool, Unreadable>,
    session: impl FnOnce() -> Result<Option<SessionFacts<'s>>, Unreadable>,
) -> bool {
    match card() {
        Err(Unreadable) | Ok(true) => return true,
        Ok(false) => {}
    }
    match session() {
        Err(Unreadable) | Ok(None) => false,
        Ok(Some(SessionFacts::Present {
            thread_id,
            pending,
            running,
        })) => thread_id == binding_thread_id && session_holds_work(pending, running),
    }
}

/// Throttle for tool-result reconciles: one may start when none is in flight and `interval_ms` has
/// passed since the last start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileClock {
    last_ms: Option<i64>,
}

impl ReconcileClock {
    /// Records a start and returns `true` when the reconcile should run.
    pub fn try_start(&mut self, now_ms: i64, in_flight: bool, interval_ms: i64) -> bool {
        if in_flight {
            return false;
        }
        if self.last_ms.is_some_and(|last| now_ms - last < interval_ms) {
            return false;
        }
        self.last_ms = Some(now_ms);
        true
    }

    /// The moment an owed reconcile is next due: `interval_ms` after the last start, or at once when
    /// none has started (`#maybeReconcileToolResults` treats a missing start as epoch 0).
    pub fn due_ms(&self, interval_ms: i64) -> i64 {
        self.last_ms.unwrap_or(0) + interval_ms
    }
}
