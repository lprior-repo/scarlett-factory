use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Rule, Tier};

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn graph(join: Join, fourth_arm: bool) -> Graph {
    let branch_count = if fourth_arm { 4 } else { 3 };
    let destination_start = 1 + branch_count;
    let sink = destination_start + 3;
    let mut nodes = vec![Node::new("source")];
    for name in ["a", "b", "c", "d"].into_iter().take(branch_count) {
        nodes.push(Node::new(name));
    }
    for name in ["x", "y", "z"] {
        let mut node = Node::new(name);
        node.join = Join::Any;
        nodes.push(node);
    }
    let mut target = Node::new("sink");
    target.join = join;
    nodes.push(target);

    nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::WeightedRandom,
            edges: (0..branch_count as u32).map(EdgeId::new).collect(),
        }],
        fallthrough_error: false,
    }];

    let mut edges = Vec::new();
    for branch in 0..branch_count {
        let mut arm = edge(branch as u32, 0, (branch + 1) as u32);
        arm.when = Some("1 == 1".to_owned());
        arm.weight = (branch as u32 + 1) * 10;
        edges.push(arm);
    }
    let routes: [&[u32]; 4] = [&[0, 2], &[0, 1], &[1, 2], &[0, 1, 2]];
    let mut next = branch_count as u32;
    for branch in 0..branch_count {
        let mut branch_groups = Vec::new();
        for destination in routes[branch] {
            let mut route = edge(
                next,
                (branch + 1) as u32,
                destination_start as u32 + destination,
            );
            route.when = Some("1 == 1".to_owned());
            edges.push(route);
            branch_groups.push(Group::first(vec![EdgeId::new(next)]));
            next += 1;
        }
        nodes[branch + 1].groups = branch_groups;
    }
    for destination in 0..3 {
        edges.push(edge(
            next,
            destination_start as u32 + destination,
            sink as u32,
        ));
        nodes[destination_start + destination as usize].groups =
            vec![Group::first(vec![EdgeId::new(next)])];
        next += 1;
    }

    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![scarlett_flow::graph::Scope {
            name: "root".to_owned(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(sink as u32)),
    }
}

#[test]
fn triple_intersection_rejects_all_and_quorum_three_but_accepts_quorum_two() {
    let all = check(graph(Join::All, false));
    assert!(
        all.as_ref()
            .err()
            .is_some_and(|issues| issues.iter().any(|issue| issue.code == "ImpossibleJoin")),
        "unexpected All result: {all:?}"
    );
    let quorum3 = check(graph(Join::Quorum(3), false));
    assert!(
        quorum3
            .as_ref()
            .err()
            .is_some_and(|issues| issues.iter().any(|issue| issue.code == "ImpossibleJoin")),
        "unexpected quorum3 result: {quorum3:?}"
    );
    let quorum2 = check(graph(Join::Quorum(2), false));
    assert!(quorum2.is_ok(), "unexpected quorum2 result: {quorum2:?}");
}

#[test]
fn fourth_arm_reaching_every_destination_makes_all_valid() {
    let all = check(graph(Join::All, true));
    assert!(all.is_ok(), "unexpected fourth-arm All result: {all:?}");
}
