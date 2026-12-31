use super::protocol::{ErrorKind, NodeResult, Record, Token};
use super::state::{Firing, Phase, Stage, State, StoredState};
use crate::check::CheckedGraph;
use crate::graph::{Graph, NodeId};
use crate::limits::{MAX_EXECUTIONS, MAX_LOG_BYTES, MAX_LOG_RECORDS, MAX_RUNNING_STEPS};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::rc::Rc;

const MAGIC: &[u8] = b"SCARLETT-FLOW";
const VERSION: u8 = 1;
const DIGEST_BYTES: usize = 32;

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

struct JsonDepth(u8);

impl JsonDepth {
    fn enter(&mut self) -> io::Result<()> {
        if self.0 == 127 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot JSON nesting limit",
            ));
        }
        self.0 += 1;
        Ok(())
    }
}

impl serde_json::ser::Formatter for JsonDepth {
    fn begin_array<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        writer.write_all(b"[")
    }

    fn end_array<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0 -= 1;
        writer.write_all(b"]")
    }

    fn begin_object<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        writer.write_all(b"{")
    }

    fn end_object<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0 -= 1;
        writer.write_all(b"}")
    }
}

struct Buffer(Vec<u8>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_LOG_BYTES - DIGEST_BYTES - self.0.len() {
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
        let mut buffer = Buffer(Vec::new());
        buffer.0.extend_from_slice(MAGIC);
        buffer.0.push(VERSION);
        buffer.0.extend_from_slice(&self.admitted_digest);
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
        Ok(buffer.0)
    }

    pub fn restore(graph: CheckedGraph, bytes: &[u8]) -> Result<Self, SnapshotError> {
        if bytes.len() > MAX_LOG_BYTES {
            return Err(SnapshotError::TooLarge);
        }
        let end = bytes
            .len()
            .checked_sub(DIGEST_BYTES)
            .ok_or(SnapshotError::Header)?;
        let (signed, checksum) = bytes.split_at(end);
        let (version, rest) = signed
            .strip_prefix(MAGIC)
            .and_then(|data| data.split_first())
            .ok_or(SnapshotError::Header)?;
        if *version != VERSION {
            return Err(SnapshotError::Version(*version));
        }
        let (digest, body) = rest
            .split_at_checked(DIGEST_BYTES)
            .ok_or(SnapshotError::Header)?;
        if &Sha256::digest(signed)[..] != checksum {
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
        for node in &mut base.nodes {
            for group in &mut node.groups {
                for tier in &mut group.tiers {
                    tier.edges.retain(|id| self.live.edge_active(*id));
                }
                group.tiers.retain(|tier| !tier.edges.is_empty());
            }
            node.groups.retain(|group| !group.tiers.is_empty());
        }
        current.entries.starts_with(&base.entries) && current.nodes.starts_with(&base.nodes)
    }

    fn valid_structure(&self, base_nodes: usize) -> bool {
        let graph = self.live.graph();
        if self.slots.len() != graph.nodes.len()
            || self.held.len() != graph.scopes.len()
            || self.scope_demand.len() != graph.scopes.len()
            || self.max_executions as usize > MAX_EXECUTIONS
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
            if firing.id.as_usize() != index + 1
                || firing.generation as usize > MAX_LOG_RECORDS
                || !self.slots[node_id].fired.contains(&firing.generation)
                || firing.attempt == 0
                || firing.attempt > node.retry.attempts
                || (firing.stage == Stage::Admitting && firing.killed)
                || firing
                    .late_timer
                    .is_some_and(|attempt| attempt != firing.attempt)
                || (firing.stage != Stage::Routing && !firing.groups.is_empty())
                || (firing.stage == Stage::Done) != firing.inputs.is_empty()
                || !firing.inputs.iter().all(|token| {
                    token.generation == firing.generation && self.valid_token(firing.node, token)
                })
            {
                return false;
            }
            if firing.stage == Stage::Done {
                continue;
            }
            open += 1;
            by_node[node_id] += 1;
            let Some(demand) = by_scope.get_mut(node.scope.as_usize()) else {
                return false;
            };
            *demand += 1;
            match firing.stage {
                Stage::Admitting | Stage::Running => {
                    if firing.outcome.is_some() || firing.late_timer.is_some() {
                        return false;
                    }
                    if firing.stage == Stage::Running {
                        running += 1;
                    }
                }
                Stage::Waiting => {
                    if firing.late_timer.is_none()
                        || !firing.outcome.as_ref().is_some_and(|outcome| {
                            super::retry::delay(&node.retry, outcome, firing.attempt).is_some()
                        })
                    {
                        return false;
                    }
                }
                Stage::Routing => {
                    if firing.outcome.is_none() || !self.valid_proposals(firing) {
                        return false;
                    }
                    routing += 1;
                }
                Stage::Done => {}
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
            && self.issued_groups.iter().all(|(id, groups)| {
                self.firing(*id).is_some_and(|firing| {
                    firing.stage == Stage::Routing
                        && groups.iter().all(|group| {
                            group.tiers.iter().all(|tier| {
                                tier.edges.iter().all(|id| {
                                    graph
                                        .edges
                                        .get(id.as_usize())
                                        .is_some_and(|edge| edge.from == firing.node)
                                })
                            })
                        })
                })
            })
    }

    fn valid_proposals(&self, firing: &Firing) -> bool {
        let graph = self.live.graph();
        let groups = self
            .issued_groups
            .get(&firing.id)
            .map_or(&graph.nodes[firing.node.as_usize()].groups, |issued| issued);
        if !firing.groups.is_empty() && firing.groups.len() != groups.len() {
            return false;
        }
        firing.groups.iter().enumerate().all(|(index, proposal)| {
            let Some(group) = groups.get(index) else {
                return false;
            };
            if proposal.group as usize != index {
                return false;
            }
            let Some(tier) = proposal.tier else {
                return proposal.candidates.is_empty();
            };
            let Some(tier) = group.tiers.get(tier as usize) else {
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
        })
    }

    fn valid_slots(&self, base_nodes: usize) -> bool {
        self.slots.iter().enumerate().all(|(index, slot)| {
            let id = NodeId::new(index as u32);
            slot.fired.bounded()
                && (index >= base_nodes) == (slot.band.is_some() || slot.added_by.is_some())
                && slot
                    .added_by
                    .is_none_or(|owner| self.firing(owner).is_some_and(|f| f.node < id))
                && slot.pending.iter().all(|(generation, inputs)| {
                    !inputs.is_empty()
                        && !slot.fired.contains(generation)
                        && inputs.iter().all(|token| {
                            token.generation == *generation && self.valid_token(id, token)
                        })
                })
        }) && self.parked.iter().all(|(id, generation)| {
            self.slots
                .get(id.as_usize())
                .is_some_and(|slot| slot.band.is_some() && slot.pending.contains_key(generation))
        })
    }

    fn valid_bands(&self) -> bool {
        let mut seen = vec![false; self.slots.len()];
        for (index, band) in self.bands.iter().enumerate() {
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
                || band.limit != fan.max_parallel as usize
                || band.fail_fast != fan.fail_fast
                || band.active_count > band.limit
                || band.active_count != band.active.iter().filter(|flag| **flag).count()
            {
                return false;
            }
            for (copy, members) in band.members.iter().enumerate() {
                if members.is_empty() {
                    return false;
                }
                for id in members {
                    let Some(slot) = self.slots.get(id.as_usize()) else {
                        return false;
                    };
                    if *id <= band.parent
                        || slot.band != Some(index)
                        || slot.copy != copy
                        || std::mem::replace(&mut seen[id.as_usize()], true)
                    {
                        return false;
                    }
                }
            }
        }
        self.slots
            .iter()
            .zip(seen)
            .all(|(slot, member)| slot.band.is_some() == member)
    }

    fn valid_barriers(&self) -> bool {
        self.additions.iter().all(|barrier| {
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
            } => self.firing(*firing).is_some_and(|source| {
                (*group as usize) < graph.edges.len()
                    && edge.is_none_or(|id| {
                        graph
                            .edges
                            .get(id.as_usize())
                            .is_some_and(|edge| edge.from == source.node)
                    })
            }),
            Record::Expanded {
                node,
                generation,
                copies,
                items,
            } => {
                *generation as usize <= MAX_LOG_RECORDS
                    && items
                        .as_array()
                        .is_some_and(|values| values.len() == copies.len())
                    && self
                        .bands
                        .iter()
                        .any(|band| band.parent == *node && band.members == *copies)
            }
            Record::FailFast(node) => self
                .bands
                .iter()
                .any(|band| band.parent == *node && band.fail_fast),
            Record::Error(_) => true,
        }
    }

    fn valid_token(&self, to: NodeId, token: &Token) -> bool {
        if to.as_usize() >= self.slots.len() || token.generation as usize > MAX_LOG_RECORDS {
            return false;
        }
        if token.from.get() == 0 {
            return token.edge.get() == u32::MAX - to.get();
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
                || std::mem::replace(&mut seen[id.as_usize() - 1], true)
            {
                return false;
            }
            last[firing.node.as_usize()] = Some(*id);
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
                let firing = &self.firings[id.as_usize() - 1];
                let Some(outcome) = &firing.outcome else {
                    return false;
                };
                slot.result = Some(NodeResult {
                    status: outcome.status,
                    output: Rc::clone(&outcome.output),
                    generation: firing.generation,
                    attempts: firing.attempt,
                });
            }
        }
        true
    }
}
