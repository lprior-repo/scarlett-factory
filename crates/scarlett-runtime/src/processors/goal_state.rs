use crate::processors::js::{TypeError, length_prefixed, opt_prop, to_js_string};
use serde_json::{Value, json};

pub const GOAL_REQUEST_CONTEXT_KEY: &str = "scarlett:goal";
pub const GOAL_OBJECTIVE_CACHE_KEY: &str = "__scarlett_goal_objective_cache";
pub const GOAL_STATE_ID: &str = "goal";
pub const GOAL_STATE_TYPE: &str = "goal";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Carry<'a> {
    Absent,
    Cleared,
    Set(&'a Value),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Store<'a> {
    Unavailable,
    Read(Option<&'a Value>),
}

pub struct GoalSignalInput<'a> {
    pub last_snapshot: Option<&'a Value>,
    pub thread_id: Option<&'a str>,
    pub carry: Carry<'a>,
    pub cache: Option<&'a Value>,
    pub store: Store<'a>,
    pub context_has_snapshot: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GoalSignal {
    Active {
        cache_key: String,
        contents: String,
        objective: Value,
    },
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

    pub fn status(&self) -> &'static str {
        match self {
            Self::Active { .. } => "active",
            Self::Clear => "none",
        }
    }

    pub fn metadata(&self) -> Value {
        match self {
            Self::Active { objective, .. } => json!({"value": {"objective": objective}}),
            Self::Clear => json!({"value": {}}),
        }
    }
}

enum Carried<'a> {
    Unset,
    Cleared,
    Record(&'a Value),
}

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

fn is_active(record: &Value) -> bool {
    matches!(opt_prop(Some(record), "status"), Some(Value::String(status)) if status == "active")
}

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
    opt_prop(Some(entry), "objective").filter(|objective| crate::non_empty_str(objective).is_some())
}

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

pub fn cache_key(record: &Value) -> Result<String, TypeError> {
    Ok(format!(
        "goal:{}{}",
        length_prefixed(opt_prop(Some(record), "objective"))?,
        length_prefixed(opt_prop(Some(record), "status"))?,
    ))
}

pub fn compute_goal_signal(input: &GoalSignalInput<'_>) -> Result<Option<GoalSignal>, TypeError> {
    let prior = opt_prop(
        opt_prop(opt_prop(input.last_snapshot, "metadata"), "value"),
        "objective",
    );
    let has_base = input
        .last_snapshot
        .is_some_and(|snapshot| !snapshot.is_null())
        && input.context_has_snapshot;
    let Some(current) = resolve_current(input, prior).filter(|record| is_active(record)) else {
        return Ok((has_base && prior.is_some_and(Value::is_object)).then_some(GoalSignal::Clear));
    };
    let key = cache_key(current)?;
    let prior_key = match prior.filter(|record| record.is_object()) {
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
