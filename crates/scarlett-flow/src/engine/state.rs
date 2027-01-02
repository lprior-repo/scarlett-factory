#![forbid(unsafe_code)]

use super::protocol::{ErrorKind, Record, RunStatus};
use crate::check::CheckedGraph;
use crate::graph::{EdgeId, LiveGraph, NodeId, ScopeId};
use crate::ids::FiringId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use crate::limits::{MAX_GRAPH_EDGES, MAX_LOG_RECORDS};

const INLINE_BITS: u32 = 64;
const _: () = assert!(INLINE_BITS == 64);
const _: () = assert!(MAX_LOG_RECORDS <= 4_294_967_295);
const _: () = assert!(MAX_GRAPH_EDGES >= 4);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Phase {
    New,
    Admitting,
    Live,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageSnapshot {
    Admitting,
    Running,
    Waiting,
    Routing,
    Done,
}

#[derive(Clone, Debug)]
pub struct FiringSnapshot {
    pub id: FiringId,
    pub node: NodeId,
    pub generation: u32,
    pub attempt: u32,
    pub stage: StageSnapshot,
    pub cancelled: bool,
    pub killed: bool,
    pub started: bool,
    pub outcome: Option<super::protocol::Outcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stage {
    Admitting,
    Running,
    Waiting,
    Routing,
    Done,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fired {
    inline: u64,
    extended: Vec<u64>,
}

impl Fired {
    #[cfg(kani)]
    pub(super) fn from_inline(bits: u64) -> Self {
        Self {
            inline: bits,
            extended: Vec::new(),
        }
    }

    #[cfg(kani)]
    pub(super) fn only_inline(&self, bits: u64) -> bool {
        self.inline == bits && self.extended.is_empty()
    }

    pub(super) fn contains(&self, generation: &u32) -> bool {
        if *generation < INLINE_BITS {
            return self.inline & (1_u64 << (*generation % INLINE_BITS)) != 0;
        }
        let Some(word) = (*generation / INLINE_BITS).checked_sub(1) else {
            return false;
        };
        let Some(word) = usize::try_from(word).ok() else {
            return false;
        };
        self.extended
            .get(word)
            .is_some_and(|bits| bits & (1_u64 << (*generation % INLINE_BITS)) != 0)
    }

    pub(super) fn insert(&mut self, generation: u32) {
        if generation < INLINE_BITS {
            self.inline |= 1_u64 << (generation % INLINE_BITS);
            return;
        }
        let Some(word) = (generation / INLINE_BITS).checked_sub(1) else {
            return;
        };
        let Some(word) = usize::try_from(word).ok() else {
            return;
        };
        if self.extended.len() <= word {
            self.extended.resize(word + 1, 0);
        }
        if let Some(bits) = self.extended.get_mut(word) {
            *bits |= 1_u64 << (generation % INLINE_BITS);
        }
    }

    pub(super) fn bounded(&self) -> bool {
        self.extended.len() <= MAX_LOG_RECORDS / 64
    }

    pub(super) fn is_empty(&self) -> bool {
        self.inline == 0 && self.extended.iter().all(|bits| *bits == 0)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Slot {
    #[serde(skip)]
    pub(super) incoming: usize,
    pub(super) open: usize,
    pub(super) pending: BTreeMap<u32, Vec<super::protocol::Token>>,
    pub(super) fired: Fired,
    pub(super) count: u32,
    #[serde(skip)]
    pub(super) result: Option<super::protocol::NodeResult>,
    pub(super) last_final: Option<FiringId>,
    pub(super) cancelled: bool,
    pub(super) killed: bool,
    pub(super) band: Option<usize>,
    pub(super) copy: usize,
    pub(super) added_by: Option<FiringId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Firing {
    pub(super) id: FiringId,
    pub(super) node: NodeId,
    pub(super) generation: u32,
    pub(super) attempt: u32,
    pub(super) inputs: Vec<super::protocol::Token>,
    pub(super) config: Rc<Value>,
    pub(super) stage: Stage,
    pub(super) cancelled: bool,
    pub(super) killed: bool,
    pub(super) started: bool,
    pub(super) late_timer: Option<u32>,
    pub(super) outcome: Option<super::protocol::Outcome>,
    pub(super) groups: Vec<super::protocol::Proposal>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Band {
    pub(super) parent: NodeId,
    pub(super) members: Vec<Vec<NodeId>>,
    pub(super) limit: usize,
    pub(super) fail_fast: bool,
    pub(super) active: Vec<bool>,
    pub(super) closed: Vec<bool>,
    pub(super) failed: bool,
    pub(super) active_count: usize,
    pub(super) items: Vec<Rc<Value>>,
}

pub struct State {
    pub(super) live: LiveGraph,
    pub(super) admitted_digest: [u8; 32],
    pub(crate) replay_pending: VecDeque<Record>,
    growth_undo: Option<Box<(LiveGraph, usize, usize, usize)>>,
    pub(super) node_ids: BTreeMap<String, NodeId>,
    pub(super) context: Rc<Value>,
    pub(super) entry: Option<NodeId>,
    pub(super) execution: u32,
    pub(super) max_executions: u32,
    pub(super) rules: super::rules::Rules,
    pub(super) phase: Phase,
    pub(super) status: RunStatus,
    pub(super) root_cancel: bool,
    pub(super) root_kill: bool,
    pub(super) restart: Option<NodeId>,
    pub(super) errors: Vec<ErrorKind>,
    pub(super) slots: Vec<Slot>,
    pub(super) firings: Vec<Firing>,
    pub(super) completed: Vec<FiringId>,
    pub(super) held: Vec<bool>,
    pub(super) scope_demand: Vec<usize>,
    pub(super) kv: BTreeMap<String, Value>,
    pub(super) queue: VecDeque<Record>,
    pub(super) parked: VecDeque<(NodeId, u32)>,
    pub(super) bands: Vec<Band>,
    pub(super) additions: Vec<super::splice::Barrier>,
    pub(super) issued_groups: BTreeMap<FiringId, Vec<crate::graph::Group>>,
    pub(super) open: usize,
    pub(super) running: usize,
    pub(super) pending_routes: usize,
    pub(super) untolerated: bool,
    pub(super) log_count: usize,
    pub(super) log_bytes: usize,
    pub(super) input_scratch: Vec<super::protocol::Token>,
    pub(super) empty_config: Rc<Value>,
    pub(super) scope_marks: Vec<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "State", deny_unknown_fields)]
pub(super) struct StoredState {
    #[serde(with = "crate::graph::snapshot")]
    live: LiveGraph,
    #[serde(skip)]
    admitted_digest: [u8; 32],
    replay_pending: VecDeque<Record>,
    #[serde(skip)]
    growth_undo: Option<Box<(LiveGraph, usize, usize, usize)>>,
    #[serde(skip)]
    node_ids: BTreeMap<String, NodeId>,
    context: Rc<Value>,
    entry: Option<NodeId>,
    execution: u32,
    max_executions: u32,
    #[serde(default = "super::rules::Rules::original")]
    rules: super::rules::Rules,
    phase: Phase,
    status: RunStatus,
    root_cancel: bool,
    root_kill: bool,
    restart: Option<NodeId>,
    errors: Vec<ErrorKind>,
    slots: Vec<Slot>,
    firings: Vec<Firing>,
    completed: Vec<FiringId>,
    held: Vec<bool>,
    scope_demand: Vec<usize>,
    kv: BTreeMap<String, Value>,
    #[serde(skip)]
    queue: VecDeque<Record>,
    parked: VecDeque<(NodeId, u32)>,
    bands: Vec<Band>,
    additions: Vec<super::splice::Barrier>,
    issued_groups: BTreeMap<FiringId, Vec<crate::graph::Group>>,
    open: usize,
    running: usize,
    pending_routes: usize,
    untolerated: bool,
    log_count: usize,
    log_bytes: usize,
    #[serde(skip)]
    input_scratch: Vec<super::protocol::Token>,
    #[serde(skip)]
    empty_config: Rc<Value>,
    #[serde(skip)]
    scope_marks: Vec<bool>,
}

#[must_use]
pub fn start(graph: CheckedGraph) -> State {
    let admitted_digest = graph.digest();
    let live = LiveGraph::new(graph);
    let graph_ref = live.graph();
    let node_count = graph_ref.nodes.len();
    let entry_count = graph_ref.entries.len();
    let scope_count = graph_ref.scopes.len();
    let queue_capacity = entry_count.min(MAX_GRAPH_EDGES);
    let mut node_ids: BTreeMap<String, NodeId> = BTreeMap::new();
    for (index, node) in graph_ref.nodes.iter().enumerate() {
        let Some(converted) = u32::try_from(index).ok() else {
            continue;
        };
        node_ids
            .entry(node.name.to_owned())
            .or_insert_with(|| NodeId::new(converted));
    }
    let mut slots = vec![Slot::default(); node_count];
    for edge in graph_ref.edges.iter() {
        if edge.back || edge.restart {
            continue;
        }
        if let Some(slot) = slots.get_mut(edge.to.as_usize()) {
            slot.incoming = slot.incoming.saturating_add(1);
        }
    }
    State {
        live,
        admitted_digest,
        replay_pending: VecDeque::new(),
        growth_undo: None,
        node_ids,
        context: Rc::new(Value::Null),
        entry: None,
        execution: 0,
        max_executions: 32,
        rules: super::rules::Rules::original(),
        phase: Phase::New,
        status: RunStatus::Success,
        root_cancel: false,
        root_kill: false,
        restart: None,
        errors: Vec::new(),
        slots,
        firings: Vec::with_capacity(node_count),
        completed: Vec::with_capacity(node_count),
        held: vec![false; scope_count],
        scope_demand: vec![0; scope_count],
        kv: BTreeMap::new(),
        queue: VecDeque::with_capacity(queue_capacity),
        parked: VecDeque::new(),
        bands: Vec::new(),
        additions: Vec::new(),
        issued_groups: BTreeMap::new(),
        open: 0,
        running: 0,
        pending_routes: 0,
        untolerated: false,
        log_count: 0,
        log_bytes: 0,
        input_scratch: Vec::with_capacity(1),
        empty_config: Rc::new(Value::Null),
        scope_marks: vec![false; scope_count],
    }
}

impl State {
    #[must_use]
    pub fn record_count(&self) -> usize {
        self.log_count
    }

    pub fn unverified(&self) -> impl Iterator<Item = &Record> {
        self.replay_pending.iter()
    }

    #[must_use]
    pub fn live(&self) -> &LiveGraph {
        &self.live
    }

    #[must_use]
    pub fn result(&self, node: NodeId) -> Option<&super::protocol::NodeResult> {
        self.slots
            .get(node.as_usize())
            .and_then(|slot| slot.result.as_ref())
    }

    #[must_use]
    pub fn result_outcome(&self, node: NodeId) -> Option<&super::protocol::Outcome> {
        let firing = self.slots.get(node.as_usize())?.last_final?;
        self.firing(firing)?.outcome.as_ref()
    }

    pub fn completions(
        &self,
    ) -> impl Iterator<Item = (NodeId, u32, u32, &super::protocol::Outcome)> + '_ {
        self.completions_from(0)
    }

    pub fn completions_from(
        &self,
        offset: usize,
    ) -> impl Iterator<Item = (NodeId, u32, u32, &super::protocol::Outcome)> + '_ {
        self.completed.iter().skip(offset).filter_map(|id| {
            let firing = self.firing(*id)?;
            Some((
                firing.node,
                firing.generation,
                firing.attempt,
                firing.outcome.as_ref()?,
            ))
        })
    }

    pub fn held(&self) -> impl Iterator<Item = ScopeId> + '_ {
        self.held.iter().enumerate().filter_map(|(index, held)| {
            held.then_some(index)
                .and_then(|value| u32::try_from(value).ok().map(ScopeId::new))
        })
    }

    #[must_use]
    pub fn status(&self) -> RunStatus {
        if self.root_cancel || self.root_kill {
            return RunStatus::Cancelled;
        }
        if !self.errors.is_empty() {
            return RunStatus::Failed;
        }
        if let Some(node) = self.live.graph().finish {
            return match self.result(node) {
                Some(result) if result.status.success() => RunStatus::Success,
                _ => RunStatus::Failed,
            };
        }
        if self.untolerated {
            return RunStatus::Failed;
        }
        self.status
    }

    pub(super) fn is_run_entry_token(&self, node: NodeId, token: &super::protocol::Token) -> bool {
        token.from.get() == 0
            && token.edge.get() == u32::MAX.saturating_sub(node.get())
            && self
                .slots
                .get(node.as_usize())
                .is_some_and(|slot| slot.band.is_none() && slot.added_by.is_none())
    }

    #[must_use]
    pub fn rules(&self) -> super::rules::Rules {
        self.rules
    }

    pub fn finished(&self) -> bool {
        self.phase == Phase::Finished
    }

    #[must_use]
    pub fn errors(&self) -> &[ErrorKind] {
        &self.errors
    }

    #[must_use]
    pub fn kv(&self) -> &BTreeMap<String, Value> {
        &self.kv
    }

    #[must_use]
    pub fn firing_snapshots(&self) -> impl Iterator<Item = FiringSnapshot> + '_ {
        self.firings.iter().map(|firing| FiringSnapshot {
            id: firing.id,
            node: firing.node,
            generation: firing.generation,
            attempt: firing.attempt,
            stage: match firing.stage {
                Stage::Admitting => StageSnapshot::Admitting,
                Stage::Running => StageSnapshot::Running,
                Stage::Waiting => StageSnapshot::Waiting,
                Stage::Routing => StageSnapshot::Routing,
                Stage::Done => StageSnapshot::Done,
            },
            cancelled: firing.cancelled,
            killed: firing.killed,
            started: firing.started,
            outcome: firing.outcome.clone(),
        })
    }

    pub fn firing_visit(&self, id: FiringId) -> Option<u32> {
        let node = self.firing(id)?.node;
        let index = usize::try_from(id.get().checked_sub(1)?).ok()?;
        u32::try_from(self.firings.get(..=index)?.iter().filter(|firing| firing.node == node).count()).ok()
    }

    pub fn firing_node(&self, id: FiringId) -> Option<NodeId> {
        self.firing(id).map(|firing| firing.node)
    }

    pub fn firing_input_sources(&self, id: FiringId) -> impl Iterator<Item = (FiringId, EdgeId)> + '_ {
        self.firing(id)
            .into_iter()
            .flat_map(|firing| firing.inputs.iter())
            .map(|token| (token.from, token.edge))
    }

    pub(super) fn firing(&self, id: FiringId) -> Option<&Firing> {
        let Some(index) = id.get().checked_sub(1).and_then(|value| usize::try_from(value).ok())
        else {
            return None;
        };
        self.firings.get(index).filter(|firing| firing.id == id)
    }

    pub(super) fn firing_mut(&mut self, id: FiringId) -> Option<&mut Firing> {
        let Some(index) = id.get().checked_sub(1).and_then(|value| usize::try_from(value).ok())
        else {
            return None;
        };
        self.firings.get_mut(index).filter(|firing| firing.id == id)
    }

    pub(super) fn error(&mut self, kind: ErrorKind, out: &mut super::protocol::Out) {
        self.errors.push(kind);
        out.records.push(Record::Error(kind));
    }

    pub(super) fn resize(&mut self) {
        let graph = self.live.graph().clone();
        let old_len = self.node_ids.len();
        for (index, node) in graph.nodes.iter().enumerate().skip(old_len) {
            let Some(converted) = u32::try_from(index).ok() else {
                continue;
            };
            self.node_ids
                .entry(node.name.to_owned())
                .or_insert_with(|| NodeId::new(converted));
        }
        if self.slots.len() < graph.nodes.len() {
            self.slots.resize_with(graph.nodes.len(), Slot::default);
        }
        if self.held.len() < graph.scopes.len() {
            self.held.resize(graph.scopes.len(), false);
        }
        if self.scope_demand.len() != graph.scopes.len() {
            self.scope_demand.resize(graph.scopes.len(), 0);
        }
        if self.scope_marks.len() != graph.scopes.len() {
            self.scope_marks.resize(graph.scopes.len(), false);
        }
        for slot in self.slots.iter_mut() {
            slot.incoming = 0;
        }
        for edge in graph.edges.iter() {
            if !self.live.edge_active(edge.id) || edge.back || edge.restart {
                continue;
            }
            if let Some(slot) = self.slots.get_mut(edge.to.as_usize()) {
                slot.incoming = slot.incoming.saturating_add(1);
            }
        }
    }

    pub(super) fn enqueue(&mut self, record: Record) {
        self.queue.push_back(record);
    }

    pub(super) fn remember_growth(&mut self, old: LiveGraph) {
        if self.pending_routes != 0 {
            self.capture_routing_changes(&old);
        }
        if self.growth_undo.is_none() {
            self.growth_undo = Some(Box::new((
                old,
                self.bands.len(),
                self.firings.len(),
                self.completed.len(),
            )));
        }
    }

    fn capture_routing_changes(&mut self, old: &LiveGraph) {
        let routing: Vec<FiringId> = self
            .firings
            .iter()
            .filter(|item| item.stage == Stage::Routing)
            .map(|item| item.id)
            .collect();
        for id in routing {
            let index = self.firing(id).map(|item| item.node.as_usize());
            if let Some(index) = index
                && let Some(previous) = old.graph().nodes.get(index)
            {
                self.capture_routing_change(id, index, previous);
            }
        }
    }

    fn capture_routing_change(&mut self, id: FiringId, index: usize, previous: &crate::graph::Node) {
        let changed = self
            .live
            .graph()
            .nodes
            .get(index)
            .is_some_and(|node| node.groups != previous.groups);
        if changed {
            self.issued_groups
                .entry(id)
                .or_insert_with(|| previous.groups.to_owned());
        }
    }

    pub(super) fn commit_growth(&mut self) {
        self.growth_undo = None;
    }

    fn rollback_completions(&mut self, completed_len: usize, old_node_count: usize) {
        use std::collections::BTreeSet;

        let mut keys = BTreeSet::<String>::new();
        let mut nodes = BTreeSet::new();
        for index in completed_len..self.completed.len() {
            let Some(id) = self.completed.get(index) else {
                continue;
            };
            let Some(firing) = self.firing(*id) else {
                continue;
            };
            if firing.node.as_usize() < old_node_count {
                nodes.insert(firing.node);
            }
            for key in firing
                .outcome
                .as_ref()
                .into_iter()
                .flat_map(|outcome| outcome.kv.keys())
            {
                keys.insert(key.clone());
            }
        }
        let mut kept_indices = Vec::new();
        for index in 0..completed_len {
            let Some(id) = self.completed.get(index) else {
                continue;
            };
            if self.firing(*id).is_none() {
                continue;
            }
            let Some(firing_index) = id.get().checked_sub(1).and_then(|value| usize::try_from(value).ok())
            else {
                continue;
            };
            kept_indices.push(firing_index);
        }
        for index in kept_indices.iter().rev() {
            let Some(firing) = self.firings.get(*index) else {
                continue;
            };
            let Some(outcome) = firing.outcome.as_ref() else {
                continue;
            };
            let node = firing.node;
            let id = firing.id;
            let generation = firing.generation;
            let attempt = firing.attempt;
            let status = outcome.status;
            let output = Rc::clone(&outcome.output);
            let kv: Vec<(String, Value)> = outcome
                .kv
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if nodes.remove(&node)
                && let Some(slot) = self.slots.get_mut(node.as_usize())
            {
                slot.result = Some(super::protocol::NodeResult {
                    status,
                    output,
                    generation,
                    attempts: attempt,
                });
                slot.last_final = Some(id);
            }
            for (key, value) in kv {
                if keys.remove(&key)
                    && let Some(current) = self.kv.get_mut(key.as_str())
                {
                    *current = value;
                }
            }
        }
        for node in nodes.iter() {
            if let Some(slot) = self.slots.get_mut(node.as_usize()) {
                slot.result = None;
                slot.last_final = None;
            }
        }
        for key in keys.iter() {
            self.kv.remove(key.as_str());
        }
        self.completed.truncate(completed_len);
    }

    pub(super) fn rollback_growth(&mut self) {
        let Some(undo) = self.growth_undo.take() else {
            return;
        };
        let (live, bands_len, firings_len, completed_len) = *undo;
        let old_node_count = live.graph().nodes.len();
        let old_scope_count = live.graph().scopes.len();
        self.live = live;
        self.bands.truncate(bands_len);
        self.rollback_completions(completed_len, old_node_count);
        self.firings.truncate(firings_len);
        self.issued_groups
            .retain(|id, _groups| id.as_usize() <= firings_len);
        self.slots.truncate(old_node_count);
        self.held.truncate(old_scope_count);
        self.scope_demand.truncate(old_scope_count);
        self.scope_marks.truncate(old_scope_count);
        self.node_ids
            .retain(|_name, node| node.as_usize() < old_node_count);
        self.parked
            .retain(|(node, _generation)| node.as_usize() < old_node_count);
        self.queue.clear();
        self.open = 0;
        self.running = 0;
        self.pending_routes = 0;
        self.scope_demand.fill(0);
        for slot in self.slots.iter_mut() {
            slot.open = 0;
        }
        for index in 0..self.firings.len() {
            let Some(firing) = self.firings.get(index) else {
                continue;
            };
            let (stage, node) = (firing.stage, firing.node);
            if stage == Stage::Done {
                continue;
            }
            self.open = self.open.saturating_add(1);
            match stage {
                Stage::Running => {
                    self.running = self.running.saturating_add(1);
                }
                Stage::Routing => {
                    self.pending_routes = self.pending_routes.saturating_add(1);
                }
                Stage::Admitting | Stage::Waiting | Stage::Done => {}
            }
            if let Some(slot) = self.slots.get_mut(node.as_usize()) {
                slot.open = slot.open.saturating_add(1);
            }
            let scope = self
                .live
                .graph()
                .nodes
                .get(node.as_usize())
                .map(|node| node.scope);
            if let Some(scope) = scope
                && let Some(demand) = self.scope_demand.get_mut(scope.as_usize())
            {
                *demand = demand.saturating_add(1);
            }
        }
        self.resize();
    }

    pub(super) fn single_input(
        &mut self,
        token: super::protocol::Token,
    ) -> Vec<super::protocol::Token> {
        let mut inputs = std::mem::take(&mut self.input_scratch);
        inputs.push(token);
        inputs
    }
}

pub(super) fn opened(state: &mut State, node: NodeId) {
    state.open = state.open.saturating_add(1);
    if let Some(slot) = state.slots.get_mut(node.as_usize()) {
        slot.open = slot.open.saturating_add(1);
    }
    let scope = state
        .live
        .graph()
        .nodes
        .get(node.as_usize())
        .map(|node| node.scope);
    if let Some(scope) = scope {
        if let Some(demand) = state.scope_demand.get_mut(scope.as_usize()) {
            *demand = demand.saturating_add(1);
        }
    }
}

pub(super) fn close(state: &mut State, id: FiringId) {
    let empty_config = Rc::clone(&state.empty_config);
    let Some(firing) = state.firing_mut(id) else {
        return;
    };
    let stage = std::mem::replace(&mut firing.stage, Stage::Done);
    if stage == Stage::Done {
        return;
    }
    let node = firing.node.as_usize();
    firing.groups = Vec::new();
    firing.config = empty_config;
    let mut inputs = std::mem::take(&mut firing.inputs);
    if stage == Stage::Running {
        state.running = state.running.saturating_sub(1);
    } else if stage == Stage::Routing {
        state.pending_routes = state.pending_routes.saturating_sub(1);
        state.issued_groups.remove(&id);
    }
    let capacity = inputs.capacity();
    inputs.clear();
    let graph = state.live.graph();
    let bound = graph
        .edges
        .len()
        .saturating_add(graph.entries.len())
        .clamp(4, MAX_GRAPH_EDGES);
    if capacity <= bound && capacity > state.input_scratch.capacity() {
        state.input_scratch = inputs;
    }
    state.open = state.open.saturating_sub(1);
    if let Some(slot) = state.slots.get_mut(node) {
        slot.open = slot.open.saturating_sub(1);
    }
    let definition = graph.nodes.get(node);
    if let Some(definition) = definition {
        if let Some(demand) = state.scope_demand.get_mut(definition.scope.as_usize()) {
            *demand = demand.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Fired;

    #[test]
    fn fired_tracks_word_boundaries_and_sparse_generations() {
        let mut fired = Fired::default();
        assert!(fired.is_empty());
        assert!(fired.bounded());

        for generation in [127, 64, 0, 10_000, 63, 64, 127] {
            fired.insert(generation);
        }

        for generation in [0, 63, 64, 127, 10_000] {
            assert!(fired.contains(&generation));
        }
        for generation in [1, 62, 65, 126, 128, 9_999] {
            assert!(!fired.contains(&generation));
        }
        assert!(!fired.is_empty());
        assert!(fired.bounded());
    }
}
