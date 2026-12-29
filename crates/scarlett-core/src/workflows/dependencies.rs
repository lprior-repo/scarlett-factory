use std::collections::{BTreeSet, HashMap};

use petgraph::algo::kosaraju_scc;
use petgraph::graph::DiGraph;

pub fn circular_workflow_ids(graphs: &HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    if graphs.is_empty() {
        return None;
    }

    let mut graph = DiGraph::<&str, ()>::with_capacity(graphs.len(), 0);
    let mut nodes = HashMap::with_capacity(graphs.len());
    let mut ids: Vec<&String> = graphs.keys().collect();
    ids.sort_unstable();
    for id in ids {
        nodes.insert(id.as_str(), graph.add_node(id.as_str()));
    }
    let mut entries: Vec<(&String, &Vec<String>)> = graphs.iter().collect();
    entries.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    for (id, references) in entries {
        let Some(&source) = nodes.get(id.as_str()) else {
            continue;
        };
        let mut targets = BTreeSet::new();
        for reference in references {
            let Some(&target) = nodes.get(reference.as_str()) else {
                continue;
            };
            if targets.insert(target) {
                graph.add_edge(source, target, ());
            }
        }
    }

    let mut cycle_ids = Vec::new();
    for component in kosaraju_scc(&graph) {
        let is_cycle = component.len() > 1
            || (component.len() == 1 && graph.contains_edge(component[0], component[0]));
        if is_cycle {
            cycle_ids.extend(component.into_iter().map(|node| graph[node].to_owned()));
        }
    }
    if cycle_ids.is_empty() {
        None
    } else {
        cycle_ids.sort_unstable();
        Some(cycle_ids)
    }
}

#[cfg(test)]
mod tests {
    use super::circular_workflow_ids;
    use std::collections::HashMap;

    fn graph(entries: &[(&str, &[&str])]) -> HashMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(id, refs)| {
                (
                    (*id).to_owned(),
                    refs.iter()
                        .map(|reference| (*reference).to_owned())
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn reports_only_cycle_participants() {
        let graphs = graph(&[
            ("a", &["b"]),
            ("b", &["a", "b", "missing"]),
            ("c", &["b"]),
            ("d", &["e"]),
            ("e", &["d"]),
            ("f", &[]),
        ]);
        assert_eq!(
            circular_workflow_ids(&graphs),
            Some(vec![
                "a".to_owned(),
                "b".to_owned(),
                "d".to_owned(),
                "e".to_owned()
            ])
        );
    }

    #[test]
    fn handles_deep_chain_without_recursion() {
        let depth = 10_000;
        let mut graphs = HashMap::new();
        for index in 0..depth {
            let next = (index + 1).to_string();
            graphs.insert(index.to_string(), vec![next]);
        }
        graphs.insert((depth - 1).to_string(), vec!["0".to_owned()]);
        let cycle = circular_workflow_ids(&graphs).expect("cycle");
        assert_eq!(cycle.len(), depth);
        assert_eq!(cycle.first().map(String::as_str), Some("0"));
        assert_eq!(cycle.last().map(String::as_str), Some("9999"));
    }

    #[test]
    fn ignores_unknown_ids_and_duplicates() {
        let graphs = graph(&[("a", &["unknown", "unknown"]), ("b", &["a"])]);
        assert_eq!(circular_workflow_ids(&graphs), None);
    }

    #[test]
    fn detects_self_loop_only() {
        let graphs = graph(&[("solo", &["solo"]), ("downstream", &["solo"])]);
        assert_eq!(
            circular_workflow_ids(&graphs),
            Some(vec!["solo".to_owned()])
        );
    }
}
