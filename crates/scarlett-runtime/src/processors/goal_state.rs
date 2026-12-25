use crate::processors::js::{TypeError, length_prefixed, opt_prop, };
use serde_json::{Value, json};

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

pub fn cache_key(record: &Value) -> Result<String, TypeError> {
    Ok(format!(
        "goal:{}{}",
        length_prefixed(opt_prop(Some(record), "objective"))?,
        length_prefixed(opt_prop(Some(record), "status"))?,
    ))
}
