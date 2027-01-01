use scarlett_flow::engine::SnapshotError;
use scarlett_flow::graph::{Graph, Node, NodeId};
use scarlett_flow::{CheckedGraph, State, check, start};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn graph(depth: usize) -> Result<CheckedGraph, Box<dyn std::error::Error>> {
    let config = (0..depth).fold(Value::Null, |value, _| {
        Value::Object(serde_json::Map::from_iter([("nested".to_owned(), value)]))
    });
    let mut node = Node::new("source");
    node.config = Rc::new(config);
    let graph = Graph {
        nodes: vec![node],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    };
    Ok(check(graph).map_err(|issues| format!("workflow rejected: {issues:?}"))?)
}

#[test]
fn unsupported_versions_return_errors_before_checksum_validation() -> TestResult {
    for version in [0, 2, u8::MAX] {
        let mut bytes = start(graph(0)?).snapshot()?;
        bytes[b"SCARLETT-FLOW".len()] = version;
        assert!(matches!(
            State::restore(graph(0)?, &bytes),
            Err(SnapshotError::Version(found)) if found == version
        ));
    }
    Ok(())
}

#[test]
fn maximum_serializable_nesting_roundtrips() -> TestResult {
    let state = start(graph(122)?);
    let bytes = state.snapshot()?;
    let restored = State::restore(graph(122)?, &bytes)?;
    assert_eq!(restored.snapshot()?, bytes);
    Ok(())
}

#[test]
fn nesting_at_decoder_limit_returns_a_serialization_error() -> TestResult {
    let state = start(graph(123)?);
    assert!(matches!(state.snapshot(), Err(SnapshotError::Data(_))));
    Ok(())
}

#[test]
fn deepest_admitted_config_returns_a_serialization_error() -> TestResult {
    let state = start(graph(127)?);
    assert!(matches!(state.snapshot(), Err(SnapshotError::Data(_))));
    Ok(())
}

#[test]
fn excessive_external_nesting_returns_a_data_error() -> TestResult {
    let mut bytes = start(graph(0)?).snapshot()?;
    bytes.truncate(b"SCARLETT-FLOW".len() + 1 + 32);
    bytes.extend_from_slice(b"{\"context\":");
    bytes.extend(std::iter::repeat_n(b'[', 128));
    bytes.extend_from_slice(b"null");
    bytes.extend(std::iter::repeat_n(b']', 128));
    bytes.push(b'}');
    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);
    let Err(SnapshotError::Data(error)) = State::restore(graph(0)?, &bytes) else {
        return Err("excessive nesting was not rejected as invalid JSON data".into());
    };
    assert!(error.to_string().contains("recursion limit exceeded"));
    Ok(())
}
