use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::rc::Rc;

use crate::ids::{EdgeId, NodeId, ScopeId};

fn is_default<T>(value: &T) -> bool
where
    T: Default + PartialEq,
{
    value == &T::default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub scopes: Vec<Scope>,
    pub entries: Vec<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<NodeId>,
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default)]
    pub env: Map<String, Value>,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            scopes: vec![Scope::default()],
            entries: Vec::new(),
            finish: None,
            params: Map::new(),
            env: Map::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scope {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ScopeId>,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            name: "root".to_owned(),
            parent: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub scope: ScopeId,
    pub kind: String,
    #[serde(default = "default_config", skip_serializing_if = "is_default_config")]
    pub config: Rc<Value>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub join: Join,
    #[serde(rename = "if", default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(
        default = "default_max_firings",
        skip_serializing_if = "is_default_max_firings"
    )]
    pub max_firings: u32,
    #[serde(default)]
    pub budget_explicit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_stall_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub retry: Retry,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fanout: Option<Fanout>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub run_on_cancel: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tolerates_failure: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fresh_workspace: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_group: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub splice: Permission,
}

fn default_config() -> Rc<Value> {
    Rc::new(Value::Object(serde_json::Map::new()))
}

fn is_default_config(value: &Rc<Value>) -> bool {
    value == &default_config()
}

const fn default_max_firings() -> u32 {
    1
}

fn is_default_max_firings(value: &u32) -> bool {
    *value == default_max_firings()
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Node {
    pub(crate) fn literal_setting(&self, name: &str) -> bool {
        self.kind == "workflow" && name == "workflow"
    }

    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            scope: ScopeId::new(0),
            kind: "noop".to_owned(),
            config: default_config(),
            join: Join::default(),
            condition: None,
            max_firings: 1,
            budget_explicit: false,
            timeout_ms: None,
            stall_ms: None,
            run_stall_ms: None,
            retry: Retry::default(),
            groups: Vec::new(),
            fanout: None,
            run_on_cancel: false,
            tolerates_failure: false,
            fresh_workspace: false,
            cancel_group: None,
            splice: Permission::default(),
        }
    }
}

impl Default for Node {
    fn default() -> Self {
        Self::new(String::new())
    }
}

impl Graph {
    pub fn merge_context(&self, caller: &Value) -> Value {
        let mut merged = match caller.as_object() {
            Some(object) => object.clone(),
            None => Map::new(),
        };
        let sections = [("params", &self.params), ("env", &self.env)];
        for (key, defaults) in sections {
            let mut values = defaults.clone();
            values.remove(crate::yaml::inputs::KEY);
            if let Some(overrides) = merged.get(key).and_then(Value::as_object) {
                values.extend(overrides.clone());
            }
            merged.insert(key.to_owned(), Value::Object(values));
        }
        Value::Object(merged)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub id: EdgeId,
    pub from: NodeId,
    pub to: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub back: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub restart: bool,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub weight: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<String>,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl Edge {
    pub fn new(id: EdgeId, from: NodeId, to: NodeId) -> Self {
        Self {
            id,
            from,
            to,
            when: None,
            map: None,
            back: false,
            restart: false,
            weight: 0,
            rank: None,
        }
    }
}

impl Default for Edge {
    fn default() -> Self {
        Self::new(EdgeId::new(0), NodeId::new(0), NodeId::new(0))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Join {
    #[default]
    All,
    Any,
    Quorum(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<Tier>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fallthrough_error: bool,
}

impl Group {
    pub fn first(edges: Vec<EdgeId>) -> Self {
        Self {
            tiers: vec![Tier {
                rule: Rule::First,
                edges,
            }],
            fallthrough_error: false,
        }
    }
}

impl Default for Group {
    fn default() -> Self {
        Self::first(Vec::new())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tier {
    #[serde(default, skip_serializing_if = "is_default")]
    pub rule: Rule,
    pub edges: Vec<EdgeId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    #[default]
    First,
    HighestWeight,
    LowestRank,
    WeightedRandom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fanout {
    pub items: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<NodeId>,
    #[serde(
        default = "default_max_parallel",
        skip_serializing_if = "is_default_max_parallel"
    )]
    pub max_parallel: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fail_fast: bool,
}

const fn default_max_parallel() -> u32 {
    1
}

fn is_default_max_parallel(value: &u32) -> bool {
    *value == default_max_parallel()
}

impl Default for Fanout {
    fn default() -> Self {
        Self {
            items: String::new(),
            until: None,
            max_parallel: 1,
            fail_fast: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Retry {
    #[serde(
        default = "default_attempts",
        skip_serializing_if = "is_default_attempts"
    )]
    pub attempts: u32,
    #[serde(
        default = "default_initial_ms",
        skip_serializing_if = "is_default_initial_ms"
    )]
    pub initial_ms: u64,
    #[serde(default = "default_factor", skip_serializing_if = "is_default_factor")]
    pub factor: u32,
    #[serde(
        default = "default_retry_max_ms",
        skip_serializing_if = "is_default_retry_max_ms"
    )]
    pub max_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub accept_partial: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub on_failure: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub on_timeout: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub jitter: bool,
}

const fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

const fn default_attempts() -> u32 {
    1
}
const fn default_initial_ms() -> u64 {
    1000
}
const fn default_factor() -> u32 {
    2
}
const fn default_retry_max_ms() -> u64 {
    60000
}
fn is_default_attempts(value: &u32) -> bool {
    *value == default_attempts()
}
fn is_default_initial_ms(value: &u64) -> bool {
    *value == default_initial_ms()
}
fn is_default_factor(value: &u32) -> bool {
    *value == default_factor()
}
fn is_default_retry_max_ms(value: &u64) -> bool {
    *value == default_retry_max_ms()
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 1,
            initial_ms: 1000,
            factor: 2,
            max_ms: 60000,
            classes: Vec::new(),
            accept_partial: false,
            on_failure: true,
            on_timeout: true,
            jitter: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    #[default]
    Deny,
    Append,
    ReplaceOwn,
    ReplacePending,
    ReplaceAll,
}
