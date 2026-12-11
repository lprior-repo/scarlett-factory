//! Goal-state signal: the `<current-objective>` snapshot.
//!
//! Port of `GoalStateProcessor.computeStateSignal` and its helpers in
//! `@mastra/core/dist/state-processor-B9kxpM53.js` (`getObjectiveFromRequestContext`,
//! `takeCachedGoalObjective`, `stableObjectiveCacheKey`, `renderObjective`).
//!
//! Carried, cached and stored records stay raw JSON, so their fields reach the same JS reads
//! and coercions as in the dist: extra fields are published, and a malformed `objective`
//! throws `TypeError` at the same point. The caller resolves the request context, the activity
//! cache and the thread store, and removes the cache entry after the call, as
//! `takeCachedGoalObjective` does.

use crate::js::{TypeError, length_prefixed, opt_prop, to_js_string, truthy};
use serde_json::{Value, json};

/// RequestContext key under which the current objective is surfaced within a turn.
pub const GOAL_REQUEST_CONTEXT_KEY: &str = "mastra:goal";
/// RequestContext key of the activity-cache entry for the objective.
pub const GOAL_OBJECTIVE_CACHE_KEY: &str = "__mastra_goal_objective_cache";
/// State-signal lane id for the current objective.
pub const GOAL_STATE_ID: &str = "goal";
/// `threadState` storage `type` namespace for the objective.
pub const GOAL_STATE_TYPE: &str = "goal";

/// What the request context holds under [`GOAL_REQUEST_CONTEXT_KEY`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Carry<'a> {
    /// The key is not set (`requestContext.has` is false).
    Absent,
    /// The key is set to `undefined`: the objective was cleared this step.
    Cleared,
    /// The key holds this value. A `null` or a non-record falls through to the cache and store.
    Set(&'a Value),
}

/// The thread-store read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Store<'a> {
    /// No thread store: the dist falls back to the cache or the prior snapshot.
    Unavailable,
    /// `store.getState(...)`; `None` is `undefined`.
    Read(Option<&'a Value>),
}

/// Inputs the dist reads from the agent, the request context and the thread store.
pub struct GoalSignalInput<'a> {
    /// `args.lastSnapshot`.
    pub last_snapshot: Option<&'a Value>,
    /// `args.threadId`; `None` is `undefined`.
    pub thread_id: Option<&'a str>,
    /// The request-context carry, see [`Carry`].
    pub carry: Carry<'a>,
    /// `requestContext.get(GOAL_OBJECTIVE_CACHE_KEY)`; `None` when unset.
    pub cache: Option<&'a Value>,
    pub store: Store<'a>,
    /// `contextWindow.hasSnapshot`.
    pub context_has_snapshot: bool,
}

/// The signal the processor emits.
#[derive(Clone, Debug, PartialEq)]
pub enum GoalSignal {
    /// An active objective, published as a snapshot of the full stored record.
    Active {
        cache_key: String,
        contents: String,
        objective: Value,
    },
    /// No active objective, but the prior snapshot held one: the snapshot is emptied.
    Clear,
}

impl GoalSignal {
    pub fn cache_key(&self) -> &str {
        match self {
            Self::Active { cache_key, .. } => cache_key,
            Self::Clear => "goal:none",
        }
    }

    pub fn contents(&self) -> &str {
        match self {
            Self::Active { contents, .. } => contents,
            Self::Clear => "\n",
        }
    }

    /// The `attributes.status` the dist sets on the signal.
    pub fn status(&self) -> &'static str {
        match self {
            Self::Active { .. } => "active",
            Self::Clear => "none",
        }
    }

    /// The dist's signal `metadata`. `Clear` carries `objective: undefined`, which JSON drops.
    pub fn metadata(&self) -> Value {
        match self {
            Self::Active { objective, .. } => json!({"value": {"objective": objective}}),
            Self::Clear => json!({"value": {}}),
        }
    }
}

/// `getObjectiveFromRequestContext`, with `undefined`, `null` and a record kept apart.
enum Carried<'a> {
    /// Nothing carried, or a value that is not a record.
    Unset,
    /// Explicitly cleared this step.
    Cleared,
    Record(&'a Value),
}

/// `isGoalObjectiveRecord`: a value whose `objective` and `status` are both strings.
fn is_record(value: &Value) -> bool {
    matches!(opt_prop(Some(value), "objective"), Some(Value::String(_)))
        && matches!(opt_prop(Some(value), "status"), Some(Value::String(_)))
}

fn carried_objective(carry: Carry<'_>) -> Carried<'_> {
    match carry {
        Carry::Absent => Carried::Unset,
        Carry::Cleared => Carried::Cleared,
        Carry::Set(value) if is_record(value) => Carried::Record(value),
        Carry::Set(_) => Carried::Unset,
    }
}

/// `status === "active"` on a value. Only objects can carry that status.
fn is_active(record: &Value) -> bool {
    matches!(opt_prop(Some(record), "status"), Some(Value::String(status)) if status == "active")
}

/// `takeCachedGoalObjective(...)?.objective` for this thread: the entry's `objective` when it is
/// truthy. Thread ids compare strictly, so `undefined` matches only an entry without one.
fn cached_objective<'a>(cache: Option<&'a Value>, thread_id: Option<&str>) -> Option<&'a Value> {
    let entry = cache?;
    let same_thread = match (thread_id, opt_prop(Some(entry), "threadId")) {
        (Some(id), Some(Value::String(stored))) => id == stored,
        (None, None) => true,
        _ => false,
    };
    if !same_thread {
        return None;
    }
    opt_prop(Some(entry), "objective").filter(|objective| truthy(Some(*objective)))
}

/// `current` in `computeStateSignal`: carry, then cache, then store, in the dist's order.
fn resolve_current<'a>(input: &GoalSignalInput<'a>, prior: Option<&'a Value>) -> Option<&'a Value> {
    match carried_objective(input.carry) {
        Carried::Cleared => None,
        Carried::Record(record) => Some(record),
        Carried::Unset => match cached_objective(input.cache, input.thread_id) {
            Some(cached) if is_active(cached) => Some(cached),
            Some(cached) => match input.store {
                Store::Unavailable => Some(cached),
                Store::Read(value) => value,
            },
            None => match input.store {
                Store::Unavailable => prior,
                Store::Read(value) => value,
            },
        },
    }
}

/// `stableObjectiveCacheKey`: `goal:` plus the length-prefixed objective and status.
pub fn cache_key(record: &Value) -> Result<String, TypeError> {
    Ok(format!(
        "goal:{}{}",
        length_prefixed(opt_prop(Some(record), "objective"))?,
        length_prefixed(opt_prop(Some(record), "status"))?,
    ))
}

/// `computeStateSignal`: emit the objective snapshot when it changed, or clear it.
pub fn compute_goal_signal(input: &GoalSignalInput<'_>) -> Result<Option<GoalSignal>, TypeError> {
    let prior = opt_prop(
        opt_prop(opt_prop(input.last_snapshot, "metadata"), "value"),
        "objective",
    );
    let has_base = truthy(input.last_snapshot) && input.context_has_snapshot;
    let Some(current) = resolve_current(input, prior).filter(|record| is_active(record)) else {
        return Ok((has_base && truthy(prior)).then_some(GoalSignal::Clear));
    };
    let key = cache_key(current)?;
    // The dist computes the prior key whenever a prior objective exists, even without a base,
    // so a malformed prior throws here regardless of `has_base`.
    let prior_key = match prior.filter(|record| truthy(Some(*record))) {
        Some(record) => Some(cache_key(record)?),
        None => None,
    };
    if has_base && prior_key.as_deref() == Some(key.as_str()) {
        return Ok(None);
    }
    Ok(Some(GoalSignal::Active {
        contents: format!(
            "\n  {}\n",
            to_js_string(opt_prop(Some(current), "objective"))
        ),
        cache_key: key,
        objective: current.clone(),
    }))
}
