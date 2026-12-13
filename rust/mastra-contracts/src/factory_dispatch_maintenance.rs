pub const STALE_BINDING_SWEEP_INTERVAL_MS: i64 = 600_000;
pub const STALE_BINDING_TTL_MS: i64 = 86_400_000;
pub const RECONCILE_INTERVAL_MS: i64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepClock {
    last_ms: Option<i64>,
}

impl SweepClock {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner<'a> {
    Absent,
    Present { context: Option<&'a str> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase<'a> {
    Working { runner: Runner<'a> },
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardFacts<'a> {
    pub stage_count: usize,
    pub phase: Option<Phase<'a>>,
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionFacts<'a> {
    Present {
        thread_id: &'a str,
        pending: bool,
        running: bool,
    },
}

fn session_holds_work(pending: bool, running: bool) -> bool {
    pending || running
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileClock {
    last_ms: Option<i64>,
}

impl ReconcileClock {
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

    pub fn due_ms(&self, interval_ms: i64) -> i64 {
        self.last_ms.unwrap_or(0) + interval_ms
    }
}
