use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId};
use scarlett_flow::yaml;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn rejection(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    match yaml::load(source) {
        Ok(_) => Err("workflow was admitted".into()),
        Err(error) => Ok(error.to_string()),
    }
}

const FANOUT_IN_LOOP: &str = r#"entry: head
finish: done
nodes:
  head: {step: noop, join: any, budget: {max_firings: 2}, next: each}
  each:
    step: noop
    budget: {max_firings: 2}
    for_each: {items: "${{ input }}", parallel: true, until: gather}
    next: gather
  gather:
    step: noop
    join: all
    budget: {max_firings: 2}
    select:
      - when: ${{ generation < 1 }}
        to: head
        back: true
      - to: done
  done: {step: noop}
"#;

#[test]
fn parallel_for_each_inside_a_loop_is_rejected() -> TestResult {
    let message = rejection(FANOUT_IN_LOOP)?;
    assert!(message.contains("FanoutInLoop"), "{message}");
    Ok(())
}


const OMITTED_UNTIL: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true}
    next: mid
  mid: {step: noop, next: sink}
  sink: {step: noop, join: all}
"#;

const EXPLICIT_UNTIL: &str = r#"entry: each
finish: sink
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", parallel: true, until: sink}
    next: mid
  mid: {step: noop, next: sink}
  sink: {step: noop, join: all}
"#;

const PLAIN_LOOP: &str = r#"entry: head
finish: done
nodes:
  head:
    step: noop
    join: any
    budget: {max_firings: 2}
    select:
      - when: ${{ generation < 1 }}
        to: head
        back: true
      - to: done
  done: {step: noop}
"#;

fn hex_digest(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    let digest = yaml::load(source)?.digest();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[test]
fn neighbouring_valid_graphs_keep_their_digests() -> TestResult {
    assert_eq!(hex_digest(OMITTED_UNTIL)?, "91c827fd57d36b1775964d72e8d0cfea34cd1e0e060f44ca82395906faa8b777");
    assert_eq!(hex_digest(EXPLICIT_UNTIL)?, "acf8ec26754dc8cdc81e9a84203fd14ed52024c8ce4005ae015be710d8704a61");
    assert_eq!(hex_digest(PLAIN_LOOP)?, "0767afdddc94dec0cfa2df03b421574ee661c1da7b5759dccc22f0dac08c06f7");
    Ok(())
}

#[test]
fn hand_built_graph_with_a_fanout_in_a_loop_still_passes_the_plain_check() -> TestResult {
    let mut head = Node::new("head");
    head.join = Join::Any;
    head.max_firings = 2;
    head.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut each = Node::new("each");
    each.max_firings = 2;
    each.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 2,
        fail_fast: false,
    });
    each.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut gather = Node::new("gather");
    gather.max_firings = 2;
    gather.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut back = Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(0));
    back.back = true;
    let graph = Graph {
        nodes: vec![head, each, gather],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            back,
        ],
        entries: vec![NodeId::new(0)],
        scopes: vec![Default::default()],
        ..Graph::default()
    };
    scarlett_flow::check(graph).map_err(|issues| format!("{issues:?}"))?;
    Ok(())
}
