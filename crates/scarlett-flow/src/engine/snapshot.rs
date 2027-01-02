use super::protocol::{ErrorKind, NodeResult, Record, Token};
use super::state::{Firing, Phase, Stage, State, StoredState};
use crate::check::CheckedGraph;
use crate::graph::{Graph, Node, NodeId};
use crate::ids::FiringId;
use crate::limits::{MAX_EXECUTIONS, MAX_LOG_BYTES, MAX_LOG_RECORDS, MAX_RUNNING_STEPS};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::rc::Rc;

const MAGIC: &[u8] = b"SCARLETT-FLOW";
const VERSION: u8 = 1;
const DIGEST_BYTES: usize = 32;
const MAX_JSON_DEPTH: u8 = 127;

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("snapshot exceeds the byte limit")]
    TooLarge,
    #[error("invalid snapshot header")]
    Header,
    #[error("unsupported snapshot version {0}")]
    Version(u8),
    #[error("snapshot checksum mismatch")]
    Checksum,
    #[error("snapshot belongs to a different admitted graph")]
    WrongGraph,
    #[error("invalid snapshot state")]
    InvalidState,
    #[error("invalid snapshot data: {0}")]
    Data(#[from] serde_json::Error),
}

fn header_len() -> usize {
    MAGIC.len() + 1 + DIGEST_BYTES
}

fn assert_state_shape(state: &State, graph: &Graph) {
    assert!(state.slots.len() == graph.nodes.len());
    assert!(state.held.len() == graph.scopes.len());
    assert!(state.scope_demand.len() == graph.scopes.len());
    assert!(state.scope_marks.len() == graph.scopes.len());
}

fn assert_snapshot_header(buffer: &Buffer, digest: &[u8; 32]) {
    assert_eq!(buffer.0.len(), header_len());
    assert!(buffer.0.starts_with(MAGIC));
    assert_eq!(buffer.0.get(MAGIC.len()), Some(&VERSION));
    assert_eq!(buffer.0.get(MAGIC.len() + 1..), Some(digest.as_slice()));
}

fn assert_snapshot_trailer(buffer: &Buffer, checksum: &[u8]) {
    let trailer_start = buffer.0.len().saturating_sub(DIGEST_BYTES);
    assert!(trailer_start >= header_len());
    assert!(trailer_start < buffer.0.len());
    assert!(buffer.0.get(trailer_start..) == Some(checksum));
}

fn assert_restored_shape(state: &State, admitted_digest: [u8; 32], base_nodes: usize) {
    assert!(state.admitted_digest == admitted_digest);
    assert!(state.slots.len() == state.live.graph().nodes.len());
    assert!(state.held.len() == state.live.graph().scopes.len());
    assert!(state.scope_demand.len() == state.live.graph().scopes.len());
    assert!(state.scope_marks.len() == state.live.graph().scopes.len());
    assert!(state.valid_structure(base_nodes));
}

struct JsonDepth(u8);

impl JsonDepth {
    fn enter(&mut self) -> io::Result<()> {
        self.0 = self
            .0
            .checked_add(1)
            .filter(|depth| *depth <= MAX_JSON_DEPTH)
            .ok_or(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot JSON nesting limit",
            ))?;
        Ok(())
    }

    fn exit(&mut self) -> io::Result<()> {
        self.0 = self.0.checked_sub(1).ok_or(io::Error::new(
            io::ErrorKind::InvalidData,
            "unbalanced snapshot JSON",
        ))?;
        Ok(())
    }
}

impl serde_json::ser::Formatter for JsonDepth {
    fn begin_array<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        writer.write_all(b"[")
    }

    fn end_array<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.exit()?;
        writer.write_all(b"]")
    }

    fn begin_object<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        writer.write_all(b"{")
    }

    fn end_object<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.exit()?;
        writer.write_all(b"}")
    }
}

struct Buffer(Vec<u8>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(limit) = MAX_LOG_BYTES
            .checked_sub(DIGEST_BYTES)
            .and_then(|n| n.checked_sub(self.0.len()))
        else {
            return Err(io::ErrorKind::FileTooLarge.into());
        };
        assert!(limit < MAX_LOG_BYTES);
        if bytes.len() > limit {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl State {
    pub fn snapshot(&self) -> Result<Vec<u8>, SnapshotError> {
        let graph = self.live.graph();
        assert_state_shape(self, graph);
        let mut buffer = Buffer(Vec::new());
        buffer.0.extend_from_slice(MAGIC);
        buffer.0.push(VERSION);
        buffer.0.extend_from_slice(&self.admitted_digest);
        assert_snapshot_header(&buffer, &self.admitted_digest);
        let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, JsonDepth(0));
        if let Err(error) = StoredState::serialize(self, &mut serializer) {
            return Err(
                if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
                    SnapshotError::TooLarge
                } else {
                    SnapshotError::Data(error)
                },
            );
        }
        let checksum = Sha256::digest(&buffer.0);
        buffer.0.extend_from_slice(&checksum);
        assert_snapshot_trailer(&buffer, &checksum);
        Ok(buffer.0)
    }

    pub fn restore(graph: CheckedGraph, bytes: &[u8]) -> Result<Self, SnapshotError> {
        if bytes.len() > MAX_LOG_BYTES {
            return Err(SnapshotError::TooLarge);
        }
        let Some(end) = bytes.len().checked_sub(DIGEST_BYTES) else {
            return Err(SnapshotError::Header);
        };
        let Some(signed) = bytes.get(..end) else {
            return Err(SnapshotError::Header);
        };
        let Some(checksum) = bytes.get(end..) else {
            return Err(SnapshotError::Header);
        };
        let Some(rest_after_magic) = signed.strip_prefix(MAGIC) else {
            return Err(SnapshotError::Header);
        };
        let Some((version, rest)) = rest_after_magic.split_first() else {
            return Err(SnapshotError::Header);
        };
        if *version != VERSION {
            return Err(SnapshotError::Version(*version));
        }
        let Some((digest, body)) = rest.split_at_checked(DIGEST_BYTES) else {
            return Err(SnapshotError::Header);
        };
        if Sha256::digest(signed).as_slice() != checksum {
            return Err(SnapshotError::Checksum);
        }
        let admitted_digest = graph.digest();
        if digest != admitted_digest {
            return Err(SnapshotError::WrongGraph);
        }
        let mut decoder = serde_json::Deserializer::from_slice(body);
        let mut state = StoredState::deserialize(&mut decoder)?;
        decoder.end()?;
        state.admitted_digest = admitted_digest;
        let base = graph.into_graph();
        let base_nodes = base.nodes.len();
        if !state.matches_base(base) {
            return Err(SnapshotError::WrongGraph);
        }
        if !state.valid_structure(base_nodes) || !state.restore_results() {
            return Err(SnapshotError::InvalidState);
        }
        state.resize();
        assert_restored_shape(&state, admitted_digest, base_nodes);
        Ok(state)
    }

    fn matches_base(&self, mut base: Graph) -> bool {
        let current = self.live.graph();
        if base.finish != current.finish
            || !current.scopes.starts_with(&base.scopes)
            || !current.edges.starts_with(&base.edges)
            || current.nodes.len() < base.nodes.len()
        {
            return false;
        }
        base.entries.retain(|id| self.live.active(*id));
        for node in base.nodes.iter_mut() {
            for group in node.groups.iter_mut() {
                for tier in group.tiers.iter_mut() {
                    tier.edges.retain(|id| self.live.edge_active(*id));
                }
                group.tiers.retain(|tier| !tier.edges.is_empty());
            }
            node.groups.retain(|group| !group.tiers.is_empty());
        }
        assert!(current.nodes.len() >= base.nodes.len());
        current.entries.starts_with(&base.entries) && current.nodes.starts_with(&base.nodes)
    }

    fn valid_structure(&self, base_nodes: usize) -> bool {
        let graph = self.live.graph();
        if self.slots.len() != graph.nodes.len()
            || self.held.len() != graph.scopes.len()
            || self.scope_demand.len() != graph.scopes.len()
            || usize::try_from(self.max_executions)
                .is_ok_and(|executions| executions > MAX_EXECUTIONS)
            || self.log_count > MAX_LOG_RECORDS
            || self.log_bytes > MAX_LOG_BYTES
            || self.log_bytes < self.log_count
            || self.errors.len() > self.log_count
            || self.running > MAX_RUNNING_STEPS
            || self.firings.len() > MAX_LOG_RECORDS
            || self.completed.len() > self.firings.len()
            || self.replay_pending.len() > self.log_count.saturating_sub(1)
            || self
                .restart
                .is_some_and(|node| node.as_usize() >= graph.nodes.len())
            || (self.entry.is_some_and(|node| node.as_usize() >= base_nodes)
                && !self.errors.contains(&ErrorKind::UnknownEntryNode))
            || (self.phase != Phase::Live && (self.open != 0 || self.held.contains(&true)))
            || (matches!(self.phase, Phase::New | Phase::Admitting) && !self.firings.is_empty())
        {
            return false;
        }
        self.valid_firings()
            && self.valid_slots(base_nodes)
            && self.valid_bands()
            && self.valid_barriers()
            && self
                .replay_pending
                .iter()
                .all(|record| self.valid_record(record))
    }

    fn valid_firings(&self) -> bool {
        let graph = self.live.graph();
        let mut by_node = vec![0usize; self.slots.len()];
        let mut by_scope = vec![0usize; self.held.len()];
        let (mut open, mut running, mut routing) = (0, 0, 0);
        for (index, firing) in self.firings.iter().enumerate() {
            let node_id = firing.node.as_usize();
            let Some(node) = graph.nodes.get(node_id) else {
                return false;
            };
            if !self.firing_shape_ok(firing, node, index) {
                return false;
            }
            if firing.stage == Stage::Done {
                continue;
            }
            open += 1;
            let Some(count) = by_node.get_mut(node_id) else {
                return false;
            };
            *count += 1;
            let Some(demand) = by_scope.get_mut(node.scope.as_usize()) else {
                return false;
            };
            *demand += 1;
            if !self.firing_stage_ok(firing, node) {
                return false;
            }
            if firing.stage == Stage::Running {
                running += 1;
            }
            if firing.stage == Stage::Routing {
                routing += 1;
            }
        }
        self.open == open
            && self.running == running
            && self.pending_routes == routing
            && self
                .slots
                .iter()
                .zip(by_node)
                .all(|(slot, count)| slot.open == count)
            && self.scope_demand == by_scope
            && self
                .issued_groups
                .iter()
                .all(|(id, groups)| self.issued_group_ok(graph, id, groups))
    }

    fn firing_shape_ok(&self, firing: &Firing, node: &Node, index: usize) -> bool {
        firing.id.as_usize() == index + 1
            && usize::try_from(firing.generation)
                .is_ok_and(|generation| generation <= MAX_LOG_RECORDS)
            && self
                .slots
                .get(firing.node.as_usize())
                .is_some_and(|slot| slot.fired.contains(&firing.generation))
            && firing.attempt != 0
            && firing.attempt <= node.retry.attempts
            && !(firing.stage == Stage::Admitting && firing.killed)
            && firing
                .late_timer
                .is_none_or(|attempt| attempt == firing.attempt)
            && (firing.stage == Stage::Routing || firing.groups.is_empty())
            && (firing.stage == Stage::Done) == firing.inputs.is_empty()
            && firing.inputs.iter().all(|token| {
                token.generation == firing.generation && self.valid_token(firing.node, token)
            })
    }

    fn firing_stage_ok(&self, firing: &Firing, node: &Node) -> bool {
        match firing.stage {
            Stage::Admitting | Stage::Running => {
                firing.outcome.is_none() && firing.late_timer.is_none()
            }
            Stage::Waiting => {
                firing.late_timer.is_some()
                    && firing.outcome.as_ref().is_some_and(|outcome| {
                        super::retry::delay(&node.retry, outcome, firing.attempt).is_some()
                    })
            }
            Stage::Routing => firing.outcome.is_some() && self.valid_proposals(firing),
            Stage::Done => true,
        }
    }

    fn issued_group_ok(
        &self,
        graph: &Graph,
        id: &FiringId,
        groups: &[crate::graph::Group],
    ) -> bool {
        let Some(firing) = self.firing(*id) else {
            return false;
        };
        firing.stage == Stage::Routing
            && groups
                .iter()
                .all(|group| self.issued_group_tiers_ok(graph, firing, group))
    }

    fn issued_group_tiers_ok(
        &self,
        graph: &Graph,
        firing: &Firing,
        group: &crate::graph::Group,
    ) -> bool {
        group.tiers.iter().all(|tier| {
            tier.edges.iter().all(|id| {
                graph
                    .edges
                    .get(id.as_usize())
                    .is_some_and(|edge| edge.from == firing.node)
            })
        })
    }

    fn valid_proposals(&self, firing: &Firing) -> bool {
        let graph = self.live.graph();
        let groups = match self.issued_groups.get(&firing.id) {
            Some(issued) => issued,
            None => match graph.nodes.get(firing.node.as_usize()) {
                Some(node) => &node.groups,
                None => return false,
            },
        };
        if !firing.groups.is_empty() && firing.groups.len() != groups.len() {
            return false;
        }
        firing
            .groups
            .iter()
            .enumerate()
            .all(|(index, proposal)| self.proposal_ok(graph, firing, groups, index, proposal))
    }

    fn proposal_ok(
        &self,
        graph: &Graph,
        firing: &Firing,
        groups: &[crate::graph::Group],
        index: usize,
        proposal: &super::protocol::Proposal,
    ) -> bool {
        let Some(group) = groups.get(index) else {
            return false;
        };
        let Ok(group_index) = usize::try_from(proposal.group) else {
            return false;
        };
        if group_index != index {
            return false;
        }
        let Some(tier_index) = proposal.tier else {
            return proposal.candidates.is_empty();
        };
        let Ok(tier_index) = usize::try_from(tier_index) else {
            return false;
        };
        let Some(tier) = group.tiers.get(tier_index) else {
            return false;
        };
        let Some(first) = proposal.candidates.first() else {
            return false;
        };
        let mut remaining = tier.edges.iter().filter(|id| **id != first.edge);
        proposal.rule == tier.rule
            && tier.edges.contains(&first.edge)
            && proposal
                .candidates
                .iter()
                .skip(1)
                .all(|candidate| remaining.any(|id| *id == candidate.edge))
            && proposal.candidates.iter().all(|candidate| {
                graph
                    .edges
                    .get(candidate.edge.as_usize())
                    .is_some_and(|edge| {
                        edge.from == firing.node
                            && edge.to == candidate.target
                            && edge.weight == candidate.weight
                            && edge.restart == candidate.restart
                    })
            })
    }

    fn valid_slots(&self, base_nodes: usize) -> bool {
        self.slots
            .iter()
            .enumerate()
            .all(|(index, slot)| self.slot_ok(index, slot, base_nodes))
            && self
                .parked
                .iter()
                .all(|(id, generation)| self.parked_ok(id, generation))
    }

    fn slot_ok(&self, index: usize, slot: &super::state::Slot, base_nodes: usize) -> bool {
        let Ok(raw) = u32::try_from(index) else {
            return false;
        };
        let id = NodeId::new(raw);
        slot.fired.bounded()
            && (index >= base_nodes) == (slot.band.is_some() || slot.added_by.is_some())
            && slot
                .added_by
                .is_none_or(|owner| self.firing(owner).is_some_and(|f| f.node < id))
            && slot
                .pending
                .iter()
                .all(|(generation, inputs)| self.slot_pending_ok(slot, id, generation, inputs))
    }

    fn slot_pending_ok(
        &self,
        slot: &super::state::Slot,
        id: NodeId,
        generation: &u32,
        inputs: &[Token],
    ) -> bool {
        !inputs.is_empty()
            && !slot.fired.contains(generation)
            && inputs
                .iter()
                .all(|token| token.generation == *generation && self.valid_token(id, token))
    }

    fn parked_ok(&self, id: &NodeId, generation: &u32) -> bool {
        self.slots
            .get(id.as_usize())
            .is_some_and(|slot| slot.band.is_some() && slot.pending.contains_key(generation))
    }

    fn valid_bands(&self) -> bool {
        let mut seen = vec![false; self.slots.len()];
        for (index, band) in self.bands.iter().enumerate() {
            if !self.band_ok(index, band, &mut seen) {
                return false;
            }
        }
        self.slots
            .iter()
            .zip(seen)
            .all(|(slot, member)| slot.band.is_some() == member)
    }

    fn band_ok(&self, index: usize, band: &super::state::Band, seen: &mut [bool]) -> bool {
        let Some(fan) = self
            .live
            .graph()
            .nodes
            .get(band.parent.as_usize())
            .and_then(|node| node.fanout.as_ref())
        else {
            return false;
        };
        let copies = band.members.len();
        if band.items.len() != copies
            || band.active.len() != copies
            || band.closed.len() != copies
            || usize::try_from(fan.max_parallel).is_ok_and(|limit| band.limit != limit)
            || band.fail_fast != fan.fail_fast
            || band.active_count > band.limit
            || band.active_count != band.active.iter().filter(|flag| **flag).count()
        {
            return false;
        }
        band.members
            .iter()
            .enumerate()
            .all(|(copy, members)| self.band_copy_ok(index, band, copy, members, seen))
    }

    fn band_copy_ok(
        &self,
        index: usize,
        band: &super::state::Band,
        copy: usize,
        members: &[NodeId],
        seen: &mut [bool],
    ) -> bool {
        if members.is_empty() {
            return false;
        }
        members
            .iter()
            .all(|id| self.band_member_ok(index, band, copy, id, seen))
    }

    fn band_member_ok(
        &self,
        index: usize,
        band: &super::state::Band,
        copy: usize,
        id: &NodeId,
        seen: &mut [bool],
    ) -> bool {
        let Some(slot) = self.slots.get(id.as_usize()) else {
            return false;
        };
        if *id <= band.parent
            || slot.band != Some(index)
            || slot.copy != copy
            || seen
                .get_mut(id.as_usize())
                .is_none_or(|flag| std::mem::replace(flag, true))
        {
            return false;
        }
        true
    }

    fn valid_barriers(&self) -> bool {
        self.additions
            .iter()
            .all(|barrier| self.barrier_ok(barrier))
    }

    fn barrier_ok(&self, barrier: &super::splice::Barrier) -> bool {
        self.firing(barrier.owner)
            .is_some_and(|f| matches!(f.stage, Stage::Routing | Stage::Done))
            && barrier.entries.iter().all(|id| {
                self.slots
                    .get(id.as_usize())
                    .is_some_and(|slot| slot.added_by == Some(barrier.owner))
            })
            && barrier.deferred.iter().all(|record| {
                matches!(record, Record::Emitted { token, .. } if token.from == barrier.owner)
                    && self.valid_record(record)
            })
    }

    fn valid_record(&self, record: &Record) -> bool {
        let graph = self.live.graph();
        match record {
            Record::Host(_) => false,
            Record::Emitted { to, token } => self.valid_token(*to, token),
            Record::Applied {
                firing,
                group,
                edge,
            } => self.record_applied_ok(graph, firing, group, edge),
            Record::Expanded {
                node,
                generation,
                copies,
                items,
            } => self.record_expanded_ok(node, generation, copies, items),
            Record::FailFast(node) => self
                .bands
                .iter()
                .any(|band| band.parent == *node && band.fail_fast),
            Record::Error(_) => true,
        }
    }

    fn record_applied_ok(
        &self,
        graph: &Graph,
        firing: &FiringId,
        group: &u32,
        edge: &Option<crate::graph::EdgeId>,
    ) -> bool {
        self.firing(*firing).is_some_and(|source| {
            usize::try_from(*group).is_ok_and(|group| group < graph.edges.len())
                && edge.is_none_or(|id| {
                    graph
                        .edges
                        .get(id.as_usize())
                        .is_some_and(|edge| edge.from == source.node)
                })
        })
    }

    fn record_expanded_ok(
        &self,
        node: &NodeId,
        generation: &u32,
        copies: &Vec<Vec<NodeId>>,
        items: &Rc<serde_json::Value>,
    ) -> bool {
        usize::try_from(*generation).is_ok_and(|generation| generation <= MAX_LOG_RECORDS)
            && items
                .as_array()
                .is_some_and(|values| values.len() == copies.len())
            && self
                .bands
                .iter()
                .any(|band| band.parent == *node && band.members == *copies)
    }

    fn valid_token(&self, to: NodeId, token: &Token) -> bool {
        if to.as_usize() >= self.slots.len()
            || usize::try_from(token.generation)
                .is_ok_and(|generation| generation > MAX_LOG_RECORDS)
        {
            return false;
        }
        if token.from.get() == 0 {
            return token.sourceless_edge_for(to);
        }
        let Some(edge) = self.live.graph().edges.get(token.edge.as_usize()) else {
            return false;
        };
        edge.to == to
            && !edge.restart
            && self.firing(token.from).is_some_and(|source| {
                source.node == edge.from
                    && source.generation.checked_add(u32::from(edge.back)) == Some(token.generation)
            })
    }

    fn restore_results(&mut self) -> bool {
        let mut last = vec![None; self.slots.len()];
        let mut seen = vec![false; self.firings.len()];
        for id in &self.completed {
            let Some(firing) = self.firing(*id) else {
                return false;
            };
            if firing.outcome.is_none()
                || !matches!(firing.stage, Stage::Done | Stage::Routing)
                || seen
                    .get_mut(id.as_usize().saturating_sub(1))
                    .is_none_or(|flag| std::mem::replace(flag, true))
            {
                return false;
            }
            let Some(last_final) = last.get_mut(firing.node.as_usize()) else {
                return false;
            };
            *last_final = Some(*id);
        }
        if self
            .firings
            .iter()
            .zip(seen)
            .any(|(f, completed)| f.stage == Stage::Routing && !completed)
        {
            return false;
        }
        for (slot, id) in self.slots.iter_mut().zip(last) {
            if slot.last_final != id {
                return false;
            }
            if let Some(id) = id {
                if !fill_slot_result(&self.firings, slot, id) {
                    return false;
                }
            }
        }
        true
    }
}

fn fill_slot_result(firings: &[Firing], slot: &mut super::state::Slot, id: FiringId) -> bool {
    let Some(firing) = firings.get(id.as_usize().saturating_sub(1)) else {
        return false;
    };
    let Some(outcome) = &firing.outcome else {
        return false;
    };
    slot.result = Some(NodeResult {
        status: outcome.status,
        output: Rc::clone(&outcome.output),
        generation: firing.generation,
        attempts: firing.attempt,
    });
    true
}
