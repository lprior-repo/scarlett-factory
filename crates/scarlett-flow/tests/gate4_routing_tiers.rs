use scarlett_flow::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Rule, Tier};

fn tier_graph(tiers: Vec<Tier>, edges: Vec<Edge>) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![
        Node::new("choose"),
        Node::new("a"),
        Node::new("b"),
        Node::new("c"),
    ];
    graph.edges = edges;
    graph.nodes[0].groups = vec![Group {
        tiers,
        fallthrough_error: false,
    }];
    graph.entries = vec![NodeId::new(0)];
    graph
}

fn edge(id: u32, to: u32, when: Option<&str>, weight: u32, rank: Option<&str>) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(0), NodeId::new(to));
    edge.when = when.map(str::to_owned);
    edge.weight = weight;
    edge.rank = rank.map(str::to_owned);
    edge
}

#[test]
fn ranked_tier_admits_computed_rank_and_excludes_null_rank_from_the_contract() {
    let graph = tier_graph(
        vec![Tier {
            rule: Rule::LowestRank,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        vec![
            edge(0, 1, Some("1 == 1"), 0, Some("1 + 1")),
            edge(1, 2, Some("1 == 1"), 0, None),
        ],
    );

    assert!(check(graph).is_ok());
}

#[test]
fn weighted_tier_admits_highest_weight_tie_with_stable_target_order() {
    let graph = tier_graph(
        vec![Tier {
            rule: Rule::HighestWeight,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        vec![
            edge(0, 2, Some("1 == 1"), 7, None),
            edge(1, 1, Some("1 == 1"), 7, None),
        ],
    );

    assert!(check(graph).is_ok());
}

#[test]
fn tiers_admit_conditional_arms_before_an_unconditional_fallthrough_arm() {
    let graph = tier_graph(
        vec![
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(0)],
            },
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(1)],
            },
        ],
        vec![
            edge(0, 1, Some("1 == 0"), 0, None),
            edge(1, 2, None, 0, None),
        ],
    );

    assert!(check(graph).is_ok());
}

#[test]
fn unconditional_arm_cannot_precede_a_later_arm_in_its_tier() {
    let graph = tier_graph(
        vec![Tier {
            rule: Rule::First,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        vec![
            edge(0, 1, None, 0, None),
            edge(1, 2, Some("1 == 1"), 0, None),
        ],
    );

    let errors = match check(graph) {
        Ok(_) => Vec::new(),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "UnconditionalArm"));
}

#[test]
fn empty_tier_between_nonempty_tiers_is_rejected() {
    let graph = tier_graph(
        vec![
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(0)],
            },
            Tier {
                rule: Rule::First,
                edges: Vec::new(),
            },
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(1)],
            },
        ],
        vec![
            edge(0, 1, Some("1 == 0"), 0, None),
            edge(1, 2, Some("1 == 1"), 0, None),
        ],
    );
    let errors = match check(graph) {
        Ok(_) => Vec::new(),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "EmptyGroup"));
}

#[test]
fn unconditional_first_tier_arm_followed_by_another_tier_is_rejected() {
    let graph = tier_graph(
        vec![
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(0)],
            },
            Tier {
                rule: Rule::First,
                edges: vec![EdgeId::new(1)],
            },
        ],
        vec![
            edge(0, 1, None, 0, None),
            edge(1, 2, Some("1 == 1"), 0, None),
        ],
    );
    let errors = match check(graph) {
        Ok(_) => Vec::new(),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "UnconditionalArm"));
}

#[test]
fn two_unconditional_first_match_arms_are_rejected() {
    let graph = tier_graph(
        vec![Tier {
            rule: Rule::First,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        vec![edge(0, 1, None, 0, None), edge(1, 2, None, 0, None)],
    );
    let errors = match check(graph) {
        Ok(_) => Vec::new(),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "UnconditionalArm"));
}

#[test]
fn fallthrough_error_is_admitted_as_a_tier_policy() {
    let mut graph = tier_graph(
        vec![Tier {
            rule: Rule::LowestRank,
            edges: vec![EdgeId::new(0)],
        }],
        vec![edge(0, 1, Some("1 == 0"), 0, None)],
    );
    graph.nodes[0].groups[0].fallthrough_error = true;

    assert!(check(graph).is_ok());
}
