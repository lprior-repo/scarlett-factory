//! Goal-state signal: the `<current-objective>` snapshot.
//!
//! Port of `GoalStateProcessor.computeStateSignal` and its helpers in
//! `@mastra/core/dist/state-processor-B9kxpM53.js`. Storage and request-context reads stay
//! with the caller: it passes what the carried value, the activity cache and the store hold.
//! Only `objective` and `status` drive the signal; the rest of the stored record does not.

fn push_field(out: &mut String, text: &str) {
    out.push_str(&format!("{}:{}", text.encode_utf16().count(), text));
}

/// State-signal lane id for the current objective.
pub const GOAL_STATE_ID: &str = "goal";
/// `threadState` storage `type` namespace for the objective.
pub const GOAL_STATE_TYPE: &str = "goal";

/// The objective fields the signal reads from a stored goal record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalObjective {
    pub objective: String,
    pub status: String,
}

/// The objective a `setObjective` or `clearObjective` surfaced on the request context this step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Carried {
    /// Nothing carried; fall through to the activity cache and the store.
    Absent,
    /// Explicitly cleared this step (`null` on the context).
    Cleared,
    /// A valid objective record carried this step.
    Present(GoalObjective),
}

/// The activity-cache entry for this thread, when present and for this thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedObjective {
    /// `None` when the cache recorded that the objective was null.
    pub objective: Option<GoalObjective>,
}

/// Result of the thread-state store read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreRead {
    /// No store, or no thread: the caller falls back to the prior snapshot.
    Unavailable,
    /// The store answered with this record (or none).
    Value(Option<GoalObjective>),
}

/// The signal the processor emits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalSignal {
    /// Objective is active; the snapshot carries its text.
    Active {
        cache_key: String,
        contents: String,
        objective: GoalObjective,
    },
    /// No active objective, but the prior snapshot held one: the snapshot is cleared.
    None,
}

/// Inputs the caller resolves before calling [`compute_goal_signal`].
pub struct GoalSignalInput<'a> {
    /// `lastSnapshot.metadata.value.objective`; `None` when no snapshot or it was cleared.
    pub prior: Option<&'a GoalObjective>,
    pub carried: Carried,
    pub cached: Option<CachedObjective>,
    /// True when a prior snapshot exists and the context window holds it.
    pub has_base: bool,
}

/// `getObjectiveFromRequestContext` + cache + store resolution, in the processor's order.
/// `store` is only invoked on the branches that read the store.
pub fn resolve_current(
    carried: Carried,
    cached: Option<CachedObjective>,
    prior: Option<&GoalObjective>,
    store: impl FnOnce() -> StoreRead,
) -> Option<GoalObjective> {
    match carried {
        Carried::Cleared => None,
        Carried::Present(objective) => Some(objective),
        Carried::Absent => match cached.and_then(|entry| entry.objective) {
            Some(cached_objective) if cached_objective.status == "active" => Some(cached_objective),
            Some(cached_objective) => match store() {
                StoreRead::Value(value) => value,
                StoreRead::Unavailable => Some(cached_objective),
            },
            None => match store() {
                StoreRead::Value(value) => value,
                StoreRead::Unavailable => prior.cloned(),
            },
        },
    }
}

/// `computeStateSignal`: emit the objective snapshot when it changed, or clear it.
pub fn compute_goal_signal(
    input: GoalSignalInput<'_>,
    store: impl FnOnce() -> StoreRead,
) -> Option<GoalSignal> {
    let current = resolve_current(input.carried, input.cached, input.prior, store);
    let base = input.has_base && input.prior.is_some();
    match current {
        Some(objective) if objective.status == "active" => {
            let cache_key = cache_key(&objective);
            if let (true, Some(prior)) = (input.has_base, input.prior)
                && cache_key == self::cache_key(prior)
            {
                return None;
            }
            Some(GoalSignal::Active {
                contents: render_objective(&objective),
                cache_key,
                objective,
            })
        }
        _ => base.then_some(GoalSignal::None),
    }
}

/// `renderObjective`: the objective text, framed by newlines and two-space indent.
pub fn render_objective(objective: &GoalObjective) -> String {
    format!("\n  {}\n", objective.objective)
}

/// `stableObjectiveCacheKey`: `goal:` plus length-prefixed objective and status.
pub fn cache_key(objective: &GoalObjective) -> String {
    let mut out = String::from("goal:");
    push_field(&mut out, &objective.objective);
    push_field(&mut out, &objective.status);
    out
}
