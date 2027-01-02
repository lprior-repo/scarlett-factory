use scarlett_flow::yaml;

fn load_error(source: &str) -> scarlett_flow::yaml_guard::Error {
    match yaml::load(source) {
        Ok(_) => panic!("expected error"),
        Err(error) => error,
    }
}

#[test]
fn select_arm_without_to_is_rejected() {
    let error = load_error("nodes:\n  a:\n    step: noop\n    next:\n      when: 'true'\n");
    assert_eq!(error.message, "arm requires string to");
    assert_eq!((error.line, error.column), (3, 5));
}

#[test]
fn empty_select_is_rejected() {
    let error = load_error("nodes:\n  a:\n    step: noop\n    select: {}\n");
    assert_eq!(error.message, "select requires arms or tiers");
    assert_eq!((error.line, error.column), (3, 5));
}

#[test]
fn empty_tier_is_rejected() {
    let error = load_error("nodes:\n  a:\n    step: noop\n    tiers:\n      - {}\n");
    assert_eq!(error.message, "tier requires arms");
    assert_eq!((error.line, error.column), (3, 5));
}

#[test]
fn empty_for_each_key_is_rejected() {
    let error = load_error(
        "nodes:\n  a:\n    step: noop\n    for_each:\n      '': 1\n      items:\n        - 1\n      parallel: false\n      max_iterations: 2\n",
    );
    assert_eq!(error.message, "unsupported serial for_each key: empty");
    assert_eq!((error.line, error.column), (3, 5));
}

#[test]
fn oversized_route_is_rejected() {
    let arms = (0..5000)
        .map(|_| "{\"when\": \"false\", \"to\": \"b\"}".to_owned())
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "nodes:\n  a:\n    step: noop\n    for_each:\n      items:\n        - 1\n      parallel: false\n      max_iterations: 2\n    select: [{arms}]\n  b:\n    step: noop\n"
    );
    let error = load_error(&source);
    assert_eq!(error.message, "route nesting too large");
    assert_eq!((error.line, error.column), (3, 5));
}

#[test]
fn oversized_binding_config_is_rejected() {
    let items = (0..6000)
        .map(|index| index.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "nodes:\n  a:\n    step: noop\n    for_each:\n      items:\n        - 1\n      parallel: false\n      max_iterations: 2\n    config:\n      arr: [{items}]\n"
    );
    let error = load_error(&source);
    assert_eq!(error.message, "binding nesting too large");
    assert_eq!((error.line, error.column), (3, 5));
}

fn fanout_source(arms: usize) -> String {
    let routes = (0..arms)
        .map(|_| "{\"when\": \"false\", \"to\": \"b\"}".to_owned())
        .collect::<Vec<_>>()
        .join(", ");
    format!("nodes:\n  a:\n    step: noop\n    select: [{routes}]\n  b:\n    step: noop\n    join: any\n")
}

#[test]
fn graph_at_the_edge_limit_loads() {
    let checked = match yaml::load(&fanout_source(scarlett_flow::limits::MAX_GRAPH_EDGES)) {
        Ok(checked) => checked,
        Err(error) => panic!("at limit: {}", error.message),
    };
    assert_eq!(
        checked.graph().edges.len(),
        scarlett_flow::limits::MAX_GRAPH_EDGES
    );
}

#[test]
fn graph_over_the_edge_limit_is_rejected() {
    let error = load_error(&fanout_source(scarlett_flow::limits::MAX_GRAPH_EDGES + 1));
    assert_eq!(error.message, "edge limit exceeded");
}
