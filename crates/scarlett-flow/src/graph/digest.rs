use serde_json::Value;
use sha2::{Digest, Sha256};

use super::model::{Edge, Fanout, Graph, Group, Node, Permission, Retry, Rule, Scope};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

const _: () = assert!(MAX_BYTES > 0);
const _: () = assert!(MAX_DEPTH > 0);
const _: () = assert!(std::mem::size_of::<[u8; 32]>() == 32);

pub(super) fn fingerprint(graph: &Graph) -> Result<[u8; 32], String> {
    let mut writer = Writer::new();
    assert!(writer.bytes == 0);
    writer.field(b"graph");
    writer.field(b"params");
    writer.map(&graph.params, 0)?;
    writer.field(b"env");
    writer.map(&graph.env, 0)?;
    writer.u64(u64_from_usize(graph.scopes.len()));
    for (index, scope) in graph.scopes.iter().enumerate() {
        writer.scope(index, scope)?;
    }
    writer.u64(u64_from_usize(graph.nodes.len()));
    for (index, node) in graph.nodes.iter().enumerate() {
        writer.node(index, node)?;
    }
    writer.u64(u64_from_usize(graph.edges.len()));
    for (index, edge) in graph.edges.iter().enumerate() {
        writer.edge(index, edge)?;
    }
    writer.u64(u64_from_usize(graph.entries.len()));
    for entry in &graph.entries {
        writer.u64(u64_from_u32(entry.get()));
    }
    match graph.finish {
        Some(id) => {
            writer.bool(true);
            writer.u64(u64_from_u32(id.get()));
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
        assert!(std::mem::size_of::<[u8; 32]>() == 32);
        assert!(std::mem::align_of::<[u8; 32]>() == 1);
        self.hash.finalize().into()
    }

    fn write(&mut self, bytes: &[u8]) {
        let before = self.bytes;
        let remaining = MAX_BYTES.saturating_sub(before);
        assert!(remaining <= MAX_BYTES);
        let accepted = bytes.len().min(remaining);
        assert!(accepted <= bytes.len());
        assert!(accepted <= remaining);
        if let Some(slice) = bytes.get(..accepted) {
            self.hash.update(slice);
        }
        self.bytes = before.saturating_add(bytes.len());
    }

    fn tag(&mut self, tag: &[u8]) {
        self.u64(u64_from_usize(tag.len()));
        self.write(tag);
    }

    fn field(&mut self, name: &[u8]) {
        self.tag(name);
    }

    fn u64(&mut self, value: u64) {
        assert!(value.to_be_bytes().len() == 8);
        self.write(&value.to_be_bytes());
    }

    fn bool(&mut self, value: bool) {
        assert!(u8::from(value) <= 1);
        self.write(&[u8::from(value)]);
    }

    fn string(&mut self, value: &str) {
        self.u64(u64_from_usize(value.len()));
        self.write(value.as_bytes());
    }

    fn optional_string(&mut self, value: Option<&str>) {
        assert!(value.is_some() == !value.is_none());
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
        self.u64(u64_from_usize(index));
        self.string(&scope.name);
        match scope.parent {
            Some(id) => {
                self.bool(true);
                self.u64(u64_from_u32(id.get()));
            }
            None => self.bool(false),
        }
        self.limit()
    }

    fn node(&mut self, index: usize, node: &Node) -> Result<(), String> {
        self.field(b"node");
        self.u64(u64_from_usize(index));
        self.string(&node.name);
        self.u64(u64_from_u32(node.scope.get()));
        self.string(&node.kind);
        self.value(&node.config, 0)?;
        self.join(node.join);
        self.optional_string(node.condition.as_deref());
        self.u64(u64_from_u32(node.max_firings));
        self.bool(node.budget_explicit);
        match node.timeout_ms {
            Some(value) => {
                self.bool(true);
                self.u64(value);
            }
            None => self.bool(false),
        }
        if let Some(limit) = node.stall_ms {
            self.field(b"step_stall");
            self.u64(limit);
        }
        if let Some(limit) = node.run_stall_ms {
            self.field(b"run_stall");
            self.u64(limit);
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
        self.u64(u64_from_usize(index));
        self.u64(u64_from_u32(edge.id.get()));
        self.u64(u64_from_u32(edge.from.get()));
        self.u64(u64_from_u32(edge.to.get()));
        self.optional_string(edge.when.as_deref());
        self.optional_string(edge.map.as_deref());
        self.bool(edge.back);
        self.bool(edge.restart);
        self.u64(u64_from_u32(edge.weight));
        self.optional_string(edge.rank.as_deref());
        self.limit()
    }

    fn join(&mut self, join: super::model::Join) {
        assert!(matches!(
            join,
            super::model::Join::All | super::model::Join::Any | super::model::Join::Quorum(_)
        ));
        self.field(b"join");
        match join {
            super::model::Join::All => self.tag(b"all"),
            super::model::Join::Any => self.tag(b"any"),
            super::model::Join::Quorum(value) => {
                self.tag(b"quorum");
                self.u64(u64_from_u32(value));
            }
        }
    }

    fn groups(&mut self, groups: &[Group]) {
        self.u64(u64_from_usize(groups.len()));
        for group in groups {
            self.bool(group.fallthrough_error);
            self.u64(u64_from_usize(group.tiers.len()));
            for tier in &group.tiers {
                self.rule(tier.rule);
                self.u64(u64_from_usize(tier.edges.len()));
                for edge in &tier.edges {
                    self.u64(u64_from_u32(edge.get()));
                }
            }
        }
    }

    fn rule(&mut self, rule: Rule) {
        assert!(matches!(
            rule,
            Rule::First | Rule::HighestWeight | Rule::LowestRank | Rule::WeightedRandom
        ));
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
                self.u64(u64_from_u32(id.get()));
            }
            None => self.bool(false),
        }
        self.u64(u64_from_u32(fanout.max_parallel));
        self.bool(fanout.fail_fast);
    }

    fn retry(&mut self, retry: &Retry) {
        self.u64(u64_from_u32(retry.attempts));
        self.u64(retry.initial_ms);
        self.u64(u64_from_u32(retry.factor));
        self.u64(retry.max_ms);
        self.u64(u64_from_usize(retry.classes.len()));
        for class in &retry.classes {
            self.string(class);
        }
        self.bool(retry.accept_partial);
        self.bool(retry.on_failure);
        self.bool(retry.on_timeout);
        self.bool(retry.jitter);
    }

    fn permission(&mut self, permission: Permission) {
        assert!(matches!(
            permission,
            Permission::Deny
                | Permission::Append
                | Permission::ReplaceOwn
                | Permission::ReplacePending
                | Permission::ReplaceAll
        ));
        self.tag(match permission {
            Permission::Deny => b"deny",
            Permission::Append => b"append",
            Permission::ReplaceOwn => b"replace_own",
            Permission::ReplacePending => b"replace_pending",
            Permission::ReplaceAll => b"replace_all",
        });
    }

    fn value(&mut self, value: &Value, depth: usize) -> Result<(), String> {
        let root = Frame::from_value(value, depth)?;
        self.run_frames(root)
    }

    fn map(&mut self, values: &serde_json::Map<String, Value>, depth: usize) -> Result<(), String> {
        let root = Frame::from_map(values, depth)?;
        self.run_frames(root)
    }

    fn run_frames(&mut self, root: Frame<'_>) -> Result<(), String> {
        assert!(root.depth <= MAX_DEPTH);
        assert!(root.next == 0);
        assert!(!root.entered);
        let mut stack: Vec<Frame<'_>> = Vec::new();
        stack.push(root);
        while let Some(frame) = stack.pop() {
            assert!(frame.depth <= MAX_DEPTH);
            assert!(frame.next <= frame.items.len() || frame.next <= frame.pairs.len());
            match frame.kind {
                FrameKind::Null | FrameKind::Bool | FrameKind::Number | FrameKind::Str => {
                    self.write_scalar(frame)?;
                }
                FrameKind::Array => self.push_array(&mut stack, frame)?,
                FrameKind::Object => self.push_object(&mut stack, frame)?,
            }
        }
        assert!(stack.is_empty());
        Ok(())
    }

    fn write_scalar(&mut self, frame: Frame<'_>) -> Result<(), String> {
        assert!(frame.next == 0);
        assert!(frame.value.is_some());
        assert!(!frame.entered);
        match frame.value {
            Some(Value::Null) => self.tag(b"null"),
            Some(Value::Bool(value)) => {
                self.tag(b"bool");
                self.bool(*value);
            }
            Some(Value::Number(value)) => {
                self.tag(b"number");
                self.string(&value.to_string());
            }
            Some(Value::String(value)) => {
                self.tag(b"string");
                self.string(value);
            }
            _ => {}
        }
        self.limit()
    }

    fn push_array<'a>(
        &mut self,
        stack: &mut Vec<Frame<'a>>,
        mut frame: Frame<'a>,
    ) -> Result<(), String> {
        assert!(frame.next <= frame.items.len());
        if !frame.entered {
            frame.entered = true;
            self.tag(b"array");
            self.u64(u64_from_usize(frame.items.len()));
        }
        if frame.next >= frame.items.len() {
            return self.limit();
        }
        let Some(child_value) = frame.items.get(frame.next) else {
            return self.limit();
        };
        let child = Frame::from_value(child_value, frame.depth + 1)?;
        frame.next += 1;
        assert!(frame.next <= frame.items.len());
        stack.push(frame);
        stack.push(child);
        Ok(())
    }

    fn push_object<'a>(
        &mut self,
        stack: &mut Vec<Frame<'a>>,
        mut frame: Frame<'a>,
    ) -> Result<(), String> {
        assert!(frame.next <= frame.pairs.len());
        if !frame.entered {
            frame.entered = true;
            self.tag(b"object");
            self.u64(u64_from_usize(frame.pairs.len()));
        }
        if frame.next >= frame.pairs.len() {
            return self.limit();
        }
        let Some((key, child_value)) = frame.pairs.get(frame.next) else {
            return self.limit();
        };
        self.string(key);
        let child = Frame::from_value(child_value, frame.depth + 1)?;
        frame.next += 1;
        assert!(frame.next <= frame.pairs.len());
        stack.push(frame);
        stack.push(child);
        Ok(())
    }

    fn limit(&self) -> Result<(), String> {
        if self.bytes > MAX_BYTES {
            Err(String::from("graph digest size limit exceeded"))
        } else {
            Ok(())
        }
    }
}

fn u64_from_u32(value: u32) -> u64 {
    let converted = u64::from(value);
    assert!(converted <= u64::from(u32::MAX));
    converted
}

fn u64_from_usize(value: usize) -> u64 {
    match u64::try_from(value) {
        Ok(converted) => {
            assert!(converted <= u64::try_from(usize::MAX).unwrap_or(u64::MAX));
            converted
        }
        Err(_) => 0,
    }
}

enum FrameKind {
    Null,
    Bool,
    Number,
    Str,
    Array,
    Object,
}

struct Frame<'a> {
    depth: usize,
    next: usize,
    entered: bool,
    kind: FrameKind,
    value: Option<&'a Value>,
    items: &'a [Value],
    pairs: Vec<(&'a str, &'a Value)>,
}

impl<'a> Frame<'a> {
    fn from_value(value: &'a Value, depth: usize) -> Result<Self, String> {
        if depth > MAX_DEPTH {
            return Err(String::from("graph digest nesting limit exceeded"));
        }
        assert!(depth <= MAX_DEPTH);
        match value {
            Value::Null => Ok(Self::scalar(value, depth, FrameKind::Null)),
            Value::Bool(_) => Ok(Self::scalar(value, depth, FrameKind::Bool)),
            Value::Number(_) => Ok(Self::scalar(value, depth, FrameKind::Number)),
            Value::String(_) => Ok(Self::scalar(value, depth, FrameKind::Str)),
            Value::Array(items) => Ok(Self {
                depth,
                next: 0,
                entered: false,
                kind: FrameKind::Array,
                value: None,
                items,
                pairs: Vec::new(),
            }),
            Value::Object(values) => {
                let mut pairs: Vec<(&'a str, &'a Value)> = values
                    .iter()
                    .map(|(key, value)| (key.as_str(), value))
                    .collect();
                pairs.sort_unstable_by(|left, right| left.0.cmp(right.0));
                assert!(pairs.len() == values.len());
                Ok(Self {
                    depth,
                    next: 0,
                    entered: false,
                    kind: FrameKind::Object,
                    value: None,
                    items: &[],
                    pairs,
                })
            }
        }
    }

    fn from_map(values: &'a serde_json::Map<String, Value>, depth: usize) -> Result<Self, String> {
        if depth > MAX_DEPTH {
            return Err(String::from("graph digest nesting limit exceeded"));
        }
        assert!(depth <= MAX_DEPTH);
        let mut pairs: Vec<(&'a str, &'a Value)> = values
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect();
        pairs.sort_unstable_by(|left, right| left.0.cmp(right.0));
        assert!(pairs.len() == values.len());
        Ok(Self {
            depth,
            next: 0,
            entered: false,
            kind: FrameKind::Object,
            value: None,
            items: &[],
            pairs,
        })
    }

    fn scalar(value: &'a Value, depth: usize, kind: FrameKind) -> Self {
        assert!(depth <= MAX_DEPTH);
        Self {
            depth,
            next: 0,
            entered: false,
            kind,
            value: Some(value),
            items: &[],
            pairs: Vec::new(),
        }
    }
}
