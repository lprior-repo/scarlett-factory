use scarlett_flow::graph::Graph;

#[derive(Debug, PartialEq, Eq)]
pub enum HostProcess {
    Unreadable { node: String, field: &'static str },
}

pub fn discover(graph: &Graph) -> Vec<HostProcess> {
    graph.nodes.iter().filter_map(|node| {
        node.config.get("hooks").map(|_| HostProcess::Unreadable {
            node: node.name.clone(),
            field: "hooks",
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::rc::Rc;
    use std::collections::BTreeMap;
    use crate::api_runs::versions::WorkflowVersion;

    #[test]
    fn malformed_node_hooks_are_unreadable() {
        let source = "nodes:\n  start:\n    step: noop\n";
        let version = WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), source.to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        };
        assert!(version.validate().is_ok());
        let checked = scarlett_flow::yaml::load(source).unwrap();
        let mut graph = checked.graph().clone();
        assert_eq!(discover(&graph), Vec::new());
        Rc::make_mut(&mut graph.nodes[0].config).as_object_mut().unwrap()
            .insert("hooks".to_owned(), json!("malformed"));
        assert_eq!(discover(&graph), vec![HostProcess::Unreadable {
            node: "start".to_owned(),
            field: "hooks",
        }]);
        let mut malformed = version;
        malformed.files.insert("workflow.yaml".to_owned(),
            "nodes:\n  start:\n    step: noop\n    hooks: malformed\n".to_owned());
        assert!(malformed.validate().is_err());
    }
}
