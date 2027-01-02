use std::collections::BTreeMap;

use scarlett_flow::graph::Graph;
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use scarlett_flow::{Event, Record, State};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Branch {
    pub group_id: String,
    pub index: u32,
    #[serde(skip)]
    pub firing: u32,
}

pub fn branch_slot(value: &str) -> Option<(u32, u32)> {
    if value.len() > 512 || value.chars().any(char::is_control) {
        return None;
    }
    let (group, rest) = value.strip_prefix("branch:")?.split_once(':')?;
    let (_, firing) = super::parse_stage_id(group)?;
    let (index, name) = rest.split_once(':')?;
    if name.is_empty() {
        return None;
    }
    Some((firing, super::stage_number(index)?))
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct BranchKey {
    parent: FiringId,
    index: u32,
}

#[derive(Clone)]
pub(super) struct Branches {
    routes: BTreeMap<(FiringId, EdgeId), u32>,
    membership: BTreeMap<FiringId, BranchKey>,
    stages: BTreeMap<FiringId, String>,
    graph: BTreeMap<FiringId, NodeId>,
}

impl Branches {
    pub(super) fn new(records: &[Record]) -> Self {
        let routes = records.iter().filter_map(|record| match record {
            Record::Applied { firing, group, edge: Some(edge) } => {
                Some(((*firing, *edge), *group))
            }
            _ => None,
        }).collect();
        Self { routes, membership: BTreeMap::new(), stages: BTreeMap::new(), graph: BTreeMap::new() }
    }

    pub(super) fn observe(&mut self, state: &State, record: &Record) {
        if let Record::Applied { firing, group, edge: Some(edge) } = record {
            self.routes.insert((*firing, *edge), *group);
        }
        let Record::Host(Event::Admitted { firing: Some(firing), attempt: 1, .. }) = record else {
            return;
        };
        let graph = state.live().graph();
        if let Some(node) = state.firing_node(*firing) {
            self.graph.insert(*firing, node);
        }
        let mut incoming = state.firing_input_sources(*firing).map(|(from, edge)| {
            let parallel = self.graph.get(&from).is_some_and(|node| is_parallel(graph, *node));
            let direct = self.routes.get(&(from, edge)).filter(|_| parallel);
            direct.map(|index| BranchKey { parent: from, index: *index })
                .or_else(|| self.membership.get(&from).copied())
        });
        if let Some(first) = incoming.next()
            && let Some(branch) = incoming.fold(first, |left, right| self.common_branch(left, right))
        {
            self.membership.insert(*firing, branch);
        }
    }

    pub(super) fn record(&mut self, firing: FiringId, id: &str, parallel: bool) -> Option<Branch> {
        if parallel {
            self.stages.insert(firing, id.to_owned());
        }
        let branch = self.membership.get(&firing)?;
        Some(Branch {
            group_id: self.stages.get(&branch.parent)?.clone(),
            index: branch.index,
            firing: branch.parent.get(),
        })
    }

    fn common_branch(&self, mut left: Option<BranchKey>, mut right: Option<BranchKey>) -> Option<BranchKey> {
        while left != right {
            let (a, b) = (left?, right?);
            if a.parent >= b.parent {
                left = self.membership.get(&a.parent).copied();
            }
            if b.parent >= a.parent {
                right = self.membership.get(&b.parent).copied();
            }
        }
        left
    }
}

pub(super) fn is_parallel(graph: &Graph, node: NodeId) -> bool {
    graph.nodes.get(node.as_usize()).is_some_and(|node| node.groups.len() > 1)
}
