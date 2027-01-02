use scarlett_flow::engine::{Admission, Candidate, Choice, Event, Proposal};
use scarlett_flow::graph::Rule;
use scarlett_flow::ids::{FiringId, NodeId};

pub type Cost = i64;

const MAX_DRAW_ATTEMPTS: u32 = 64;
const UUID_RANDOM_PREFIX: usize = 6;
const UUID_RANDOM_SUFFIX: usize = 2;
const DRAW_BYTES: usize = UUID_RANDOM_PREFIX + UUID_RANDOM_SUFFIX;

#[derive(Clone, Debug, Default)]
pub struct PolicyView {
    pub project: String,
    pub approved: bool,
    pub remaining: Cost,
    pub capacity: usize,
}

#[derive(Clone, Debug)]
pub struct AdmitRequest {
    pub firing: Option<FiringId>,
    pub attempt: u32,
    pub node: Option<NodeId>,
    pub kind: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RouteRequest {
    pub firing: FiringId,
    pub attempt: u32,
    pub groups: Vec<Proposal>,
    pub restart_allowed: bool,
}

pub enum Reply {
    Now { event: Event, reserve: Cost },
    Later,
}

pub trait Policy {
    fn admit(&self, view: &PolicyView, request: &AdmitRequest) -> Reply;
    fn route(&self, view: &PolicyView, request: &RouteRequest) -> Reply;
}

#[derive(Clone, Debug)]
pub struct StandardPolicy {
    pub model_cost: Cost,
    pub approve_publish: bool,
}

impl Default for StandardPolicy {
    fn default() -> Self {
        Self {
            model_cost: 0,
            approve_publish: false,
        }
    }
}

impl Policy for StandardPolicy {
    fn admit(&self, view: &PolicyView, request: &AdmitRequest) -> Reply {
        let kind = match request.kind.as_deref() {
            Some(kind) => kind,
            None => "noop",
        };
        let reserve = match kind {
            "model" => {
                if self.model_cost <= 0 {
                    return Reply::Later;
                }
                self.model_cost
            }
            "publish" => {
                if !self.approve_publish || !view.approved {
                    return Reply::Later;
                }
                0
            }
            "process" | "judge" | "noop" | "ask" | "workflow" => 0,
            _ => return Reply::Later,
        };
        if view.remaining < 0 || reserve > view.remaining {
            return Reply::Later;
        }
        if view.capacity == 0 {
            return Reply::Later;
        }
        assert!(
            matches!(
                kind,
                "model" | "publish" | "process" | "judge" | "noop" | "ask" | "workflow"
            ),
            "only known kinds reach admission"
        );
        assert!(reserve >= 0, "computed reserve must be non-negative");
        assert!(
            reserve <= view.remaining,
            "reserve must fit the remaining budget"
        );
        Reply::Now {
            event: Event::Admitted {
                firing: request.firing,
                attempt: request.attempt,
                decision: Admission::Admit,
            },
            reserve,
        }
    }

    fn route(&self, _view: &PolicyView, request: &RouteRequest) -> Reply {
        let group_count = request.groups.len();
        assert!(
            group_count <= usize::MAX / 2,
            "group count must leave room for pairing"
        );
        let mut choices = Vec::with_capacity(group_count);
        for group in &request.groups {
            choices.push(route_choice(group, request.restart_allowed));
        }
        validate_choices(&choices, group_count);
        Reply::Now {
            event: Event::Routed {
                firing: request.firing,
                attempt: request.attempt,
                choices,
            },
            reserve: 0,
        }
    }
}

fn weighted_edge(candidates: &[Candidate]) -> Option<(&Candidate, u64)> {
    assert!(
        !candidates.is_empty(),
        "weighted routing requires candidates"
    );
    let total = candidates
        .iter()
        .try_fold(0u64, |sum, c| sum.checked_add(u64::from(c.weight)))?;
    if total == 0 {
        return None;
    }
    assert!(
        total > 0,
        "total weight must be positive after the zero check"
    );
    let draw = bounded_draw(total);
    assert!(draw < total, "draw must fall below the total weight bound");
    let mut remaining = draw;
    let mut picked: Option<&Candidate> = None;
    for candidate in candidates {
        let weight = u64::from(candidate.weight);
        if remaining < weight {
            picked = Some(candidate);
            break;
        }
        remaining -= weight;
    }
    assert!(
        picked.is_some(),
        "a draw below total weight must select a candidate"
    );
    picked.map(|candidate| (candidate, draw))
}

fn bounded_draw(bound: u64) -> u64 {
    assert!(bound > 0, "draw bound must be positive");
    let limit = u64::MAX - (u64::MAX % bound);
    assert!(limit > 0, "rejection limit must be positive");
    for _ in 0..MAX_DRAW_ATTEMPTS {
        let value = raw_draw();
        if value < limit {
            let draw = value % bound;
            assert!(draw < bound, "reduced draw must stay below the bound");
            return draw;
        }
    }
    let fallback = raw_draw() % bound;
    assert!(fallback < bound, "fallback draw must stay below the bound");
    fallback
}

fn raw_draw() -> u64 {
    let id = uuid::Uuid::new_v4();
    let bytes = id.as_bytes();
    let mut random = [0u8; DRAW_BYTES];
    let prefix = bytes.get(..UUID_RANDOM_PREFIX);
    let suffix = bytes.get(10..10 + UUID_RANDOM_SUFFIX);
    assert!(prefix.is_some(), "uuid prefix slice must be in range");
    assert!(suffix.is_some(), "uuid suffix slice must be in range");
    let (Some(prefix), Some(suffix)) = (prefix, suffix) else {
        return 0;
    };
    let Some(random_prefix) = random.get_mut(..UUID_RANDOM_PREFIX) else {
        return 0;
    };
    random_prefix.copy_from_slice(prefix);
    let Some(random_suffix) = random.get_mut(UUID_RANDOM_PREFIX..) else {
        return 0;
    };
    random_suffix.copy_from_slice(suffix);
    u64::from_le_bytes(random)
}

fn route_choice(group: &Proposal, restart_allowed: bool) -> Choice {
    let mut choice = Choice {
        group: group.group,
        edge: None,
        draw: None,
        reason: None,
        blocked: false,
    };
    let weighted = group.rule == Rule::WeightedRandom && !group.candidates.is_empty();
    let winner = if weighted {
        match weighted_edge(&group.candidates) {
            Some((candidate, draw)) => {
                choice.draw = Some(draw);
                Some(candidate)
            }
            None => {
                choice.blocked = true;
                choice.reason = Some("invalid route weights".into());
                None
            }
        }
    } else {
        group.candidates.first()
    };
    if let Some(winner) = winner {
        if winner.restart && !restart_allowed {
            choice.blocked = true;
            choice.draw = None;
            choice.reason = Some("restart limit reached".into());
        } else {
            choice.edge = Some(winner.edge);
        }
    }
    choice
}

fn validate_choices(choices: &[Choice], group_count: usize) {
    assert_eq!(
        choices.len(),
        group_count,
        "one choice per input group must be produced"
    );
    assert!(
        choices
            .iter()
            .all(|choice| !choice.blocked || choice.reason.is_some()),
        "every blocked choice must carry a reason"
    );
    assert!(
        choices
            .iter()
            .all(|choice| !choice.blocked || choice.draw.is_none()),
        "blocked choices must not carry a draw"
    );
    assert!(
        choices
            .iter()
            .all(|choice| choice.edge.is_none() || !choice.blocked),
        "an admitted edge must not be blocked"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_flow::graph::Rule;
    use scarlett_flow::ids::EdgeId;

    fn view() -> PolicyView {
        PolicyView {
            project: "project".to_owned(),
            approved: true,
            remaining: 100,
            capacity: 1,
        }
    }

    fn request(kind: &str) -> AdmitRequest {
        AdmitRequest {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            node: Some(NodeId::new(3)),
            kind: Some(kind.to_owned()),
        }
    }

    #[test]
    fn standard_policy_admits_free_work_and_reserves_model_cost() {
        let policy = StandardPolicy {
            model_cost: 7,
            approve_publish: false,
        };
        assert!(matches!(
            policy.admit(&view(), &request("noop")),
            Reply::Now { reserve: 0, .. }
        ));
        assert!(matches!(
            policy.admit(&view(), &request("model")),
            Reply::Now { reserve: 7, .. }
        ));
    }

    #[test]
    fn standard_policy_defers_invalid_cost_unapproved_publish_and_no_capacity() {
        let mut policy = StandardPolicy::default();
        assert!(matches!(
            policy.admit(&view(), &request("model")),
            Reply::Later
        ));
        policy.model_cost = 4;
        assert!(matches!(
            policy.admit(&view(), &request("publish")),
            Reply::Later
        ));
        let mut no_capacity = view();
        no_capacity.capacity = 0;
        assert!(matches!(
            policy.admit(&no_capacity, &request("noop")),
            Reply::Later
        ));
        let mut invalid_budget = view();
        invalid_budget.remaining = -1;
        assert!(matches!(
            policy.admit(&invalid_budget, &request("noop")),
            Reply::Later
        ));
    }

    #[test]
    fn weighted_routing_blocks_zero_total_weight_with_a_reason() {
        let policy = StandardPolicy::default();
        let group = Proposal {
            group: 0,
            tier: Some(0),
            rule: Rule::WeightedRandom,
            candidates: vec![Candidate {
                edge: EdgeId::new(1),
                weight: 0,
                target: NodeId::new(1),
                rank: None,
                restart: false,
            }],
        };
        let Reply::Now {
            event: Event::Routed { choices, .. },
            ..
        } = policy.route(
            &view(),
            &RouteRequest {
                firing: FiringId::new(1),
                attempt: 0,
                groups: vec![group],
                restart_allowed: true,
            },
        )
        else {
            panic!("route deferred")
        };
        assert!(choices[0].blocked);
        assert_eq!(choices[0].reason.as_deref(), Some("invalid route weights"));
    }

    #[test]
    fn routing_preserves_group_order_and_first_candidate_order() {
        let policy = StandardPolicy::default();
        let groups = vec![
            Proposal {
                group: 4,
                tier: Some(0),
                rule: Rule::First,
                candidates: vec![Candidate {
                    edge: EdgeId::new(8),
                    weight: 1,
                    target: NodeId::new(1),
                    rank: None,
                    restart: false,
                }],
            },
            Proposal {
                group: 9,
                tier: Some(0),
                rule: Rule::First,
                candidates: vec![Candidate {
                    edge: EdgeId::new(3),
                    weight: 1,
                    target: NodeId::new(2),
                    rank: None,
                    restart: false,
                }],
            },
        ];
        let Reply::Now {
            event: Event::Routed { choices, .. },
            ..
        } = policy.route(
            &view(),
            &RouteRequest {
                firing: FiringId::new(1),
                attempt: 0,
                groups,
                restart_allowed: true,
            },
        )
        else {
            panic!("route deferred")
        };
        assert_eq!(choices[0].group, 4);
        assert_eq!(choices[0].edge, Some(EdgeId::new(8)));
        assert_eq!(choices[1].group, 9);
        assert_eq!(choices[1].edge, Some(EdgeId::new(3)));
    }

    #[test]
    fn routing_blocks_restart_candidates_when_restart_is_not_allowed() {
        let policy = StandardPolicy::default();
        let group = Proposal {
            group: 0,
            tier: Some(0),
            rule: Rule::First,
            candidates: vec![Candidate {
                edge: EdgeId::new(1),
                weight: 1,
                target: NodeId::new(1),
                rank: None,
                restart: true,
            }],
        };
        let Reply::Now {
            event: Event::Routed { choices, .. },
            ..
        } = policy.route(
            &view(),
            &RouteRequest {
                firing: FiringId::new(1),
                attempt: 0,
                groups: vec![group],
                restart_allowed: false,
            },
        )
        else {
            panic!("route deferred")
        };
        assert!(choices[0].blocked);
        assert_eq!(choices[0].reason.as_deref(), Some("restart limit reached"));
    }

    #[test]
    fn weighted_routes_have_a_bounded_draw_and_valid_edge() {
        let policy = StandardPolicy::default();
        let group = Proposal {
            group: 0,
            tier: Some(0),
            rule: Rule::WeightedRandom,
            candidates: vec![
                Candidate {
                    edge: EdgeId::new(1),
                    weight: 2,
                    target: NodeId::new(1),
                    rank: None,
                    restart: false,
                },
                Candidate {
                    edge: EdgeId::new(2),
                    weight: 3,
                    target: NodeId::new(2),
                    rank: None,
                    restart: false,
                },
            ],
        };
        let Reply::Now {
            event: Event::Routed { choices, .. },
            ..
        } = policy.route(
            &view(),
            &RouteRequest {
                firing: FiringId::new(1),
                attempt: 0,
                groups: vec![group],
                restart_allowed: true,
            },
        )
        else {
            panic!("route deferred")
        };
        assert!(choices[0].draw.is_some_and(|draw| draw < 5));
        assert!(choices[0].edge.is_some_and(|id| matches!(id.get(), 1 | 2)));
    }
}
