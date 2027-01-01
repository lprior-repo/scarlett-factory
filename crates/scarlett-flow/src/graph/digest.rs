use serde_json::Value;
use sha2::{Digest, Sha256};

use super::model::{Edge, Fanout, Graph, Group, Node, Permission, Retry, Rule, Scope};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

pub(super) fn fingerprint(graph: &Graph) -> Result<[u8; 32], String> {
    let mut writer = Writer::new();
    writer.field(b"graph");
    writer.field(b"params");
    writer.map(&graph.params, 0)?;
    writer.field(b"env");
    writer.map(&graph.env, 0)?;
    writer.u64(graph.scopes.len() as u64);
    for (index, scope) in graph.scopes.iter().enumerate() {
        writer.scope(index, scope)?;
    }
    writer.u64(graph.nodes.len() as u64);
    for (index, node) in graph.nodes.iter().enumerate() {
        writer.node(index, node)?;
    }
    writer.u64(graph.edges.len() as u64);
    for (index, edge) in graph.edges.iter().enumerate() {
        writer.edge(index, edge)?;
    }
    writer.u64(graph.entries.len() as u64);
    for entry in &graph.entries {
        writer.u64(entry.get() as u64);
    }
    match graph.finish {
        Some(id) => {
            writer.bool(true);
            writer.u64(id.get() as u64);
        }
        None => writer.bool(false),
    }
    writer.limit()?;
    Ok(writer.finish())
}

struct Writer {
    hash: Sha256,
    bytes: usize,
}

impl Writer {
    fn new() -> Self {
        Self {
            hash: Sha256::new(),
            bytes: 0,
        }
    }

    fn finish(self) -> [u8; 32] {
        self.hash.finalize().into()
    }

    fn write(&mut self, bytes: &[u8]) {
        let remaining = MAX_BYTES.saturating_sub(self.bytes);
        let accepted = bytes.len().min(remaining);
        self.bytes = self.bytes.saturating_add(bytes.len());
        self.hash.update(&bytes[..accepted]);
    }

    fn tag(&mut self, tag: &[u8]) {
        self.u64(tag.len() as u64);
        self.write(tag);
    }

    fn field(&mut self, name: &[u8]) {
        self.tag(name);
    }

    fn u64(&mut self, value: u64) {
        self.write(&value.to_be_bytes());
    }

    fn bool(&mut self, value: bool) {
        self.write(&[u8::from(value)]);
    }

    fn string(&mut self, value: &str) {
        self.u64(value.len() as u64);
        self.write(value.as_bytes());
    }

    fn optional_string(&mut self, value: Option<&str>) {
        match value {
            Some(value) => {
                self.bool(true);
                self.string(value);
            }
            None => self.bool(false),
        }
    }

    fn scope(&mut self, index: usize, scope: &Scope) -> Result<(), String> {
        self.field(b"scope");
        self.u64(index as u64);
        self.string(&scope.name);
        match scope.parent {
            Some(id) => {
                self.bool(true);
                self.u64(id.get() as u64);
            }
            None => self.bool(false),
        }
        self.limit()
    }

    fn node(&mut self, index: usize, node: &Node) -> Result<(), String> {
        self.field(b"node");
        self.u64(index as u64);
        self.string(&node.name);
        self.u64(node.scope.get() as u64);
        self.string(&node.kind);
        self.value(&node.config, 0)?;
        self.join(node.join);
        self.optional_string(node.condition.as_deref());
        self.u64(node.max_firings as u64);
        self.bool(node.budget_explicit);
        match node.timeout_ms {
            Some(value) => {
                self.bool(true);
                self.u64(value);
            }
            None => self.bool(false),
        }
        self.retry(&node.retry);
        self.groups(&node.groups);
        match &node.fanout {
            Some(value) => {
                self.bool(true);
                self.fanout(value);
            }
            None => self.bool(false),
        }
        self.bool(node.run_on_cancel);
        self.bool(node.tolerates_failure);
        self.optional_string(node.cancel_group.as_deref());
        self.permission(node.splice);
        self.limit()
    }

    fn edge(&mut self, index: usize, edge: &Edge) -> Result<(), String> {
        self.field(b"edge");
        self.u64(index as u64);
        self.u64(edge.id.get() as u64);
        self.u64(edge.from.get() as u64);
        self.u64(edge.to.get() as u64);
        self.optional_string(edge.when.as_deref());
        self.optional_string(edge.map.as_deref());
        self.bool(edge.back);
        self.bool(edge.restart);
        self.u64(edge.weight as u64);
        self.optional_string(edge.rank.as_deref());
        self.limit()
    }

    fn join(&mut self, join: super::model::Join) {
        self.field(b"join");
        match join {
            super::model::Join::All => self.tag(b"all"),
            super::model::Join::Any => self.tag(b"any"),
            super::model::Join::Quorum(value) => {
                self.tag(b"quorum");
                self.u64(value as u64);
            }
        }
    }

    fn groups(&mut self, groups: &[Group]) {
        self.u64(groups.len() as u64);
        for group in groups {
            self.bool(group.fallthrough_error);
            self.u64(group.tiers.len() as u64);
            for tier in &group.tiers {
                self.rule(tier.rule);
                self.u64(tier.edges.len() as u64);
                for edge in &tier.edges {
                    self.u64(edge.get() as u64);
                }
            }
        }
    }

    fn rule(&mut self, rule: Rule) {
        self.tag(match rule {
            Rule::First => b"first",
            Rule::HighestWeight => b"highest_weight",
            Rule::LowestRank => b"lowest_rank",
            Rule::WeightedRandom => b"weighted_random",
        });
    }

    fn fanout(&mut self, fanout: &Fanout) {
        self.string(&fanout.items);
        match fanout.until {
            Some(id) => {
                self.bool(true);
                self.u64(id.get() as u64);
            }
            None => self.bool(false),
        }
        self.u64(fanout.max_parallel as u64);
        self.bool(fanout.fail_fast);
    }

    fn retry(&mut self, retry: &Retry) {
        self.u64(retry.attempts as u64);
        self.u64(retry.initial_ms);
        self.u64(retry.factor as u64);
        self.u64(retry.max_ms);
        self.u64(retry.classes.len() as u64);
        for class in &retry.classes {
            self.string(class);
        }
        self.bool(retry.accept_partial);
        self.bool(retry.on_failure);
        self.bool(retry.on_timeout);
        self.bool(retry.jitter);
    }

    fn permission(&mut self, permission: Permission) {
        self.tag(match permission {
            Permission::Deny => b"deny",
            Permission::Append => b"append",
            Permission::ReplaceOwn => b"replace_own",
            Permission::ReplacePending => b"replace_pending",
            Permission::ReplaceAll => b"replace_all",
        });
    }

    fn value(&mut self, value: &Value, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(String::from("graph digest nesting limit exceeded"));
        }
        match value {
            Value::Null => self.tag(b"null"),
            Value::Bool(value) => {
                self.tag(b"bool");
                self.bool(*value);
            }
            Value::Number(value) => {
                self.tag(b"number");
                self.string(&value.to_string());
            }
            Value::String(value) => {
                self.tag(b"string");
                self.string(value);
            }
            Value::Array(values) => {
                self.tag(b"array");
                self.u64(values.len() as u64);
                for value in values {
                    self.value(value, depth + 1)?;
                }
            }
            Value::Object(values) => self.map(values, depth)?,
        }
        self.limit()
    }

    fn map(&mut self, values: &serde_json::Map<String, Value>, depth: usize) -> Result<(), String> {
        self.tag(b"object");
        let mut keys: Vec<&str> = values.keys().map(String::as_str).collect();
        keys.sort_unstable();
        self.u64(keys.len() as u64);
        for key in keys {
            self.string(key);
            if let Some(value) = values.get(key) {
                self.value(value, depth + 1)?;
            }
        }
        self.limit()
    }

    fn limit(&self) -> Result<(), String> {
        if self.bytes > MAX_BYTES {
            Err(String::from("graph digest size limit exceeded"))
        } else {
            Ok(())
        }
    }
}
