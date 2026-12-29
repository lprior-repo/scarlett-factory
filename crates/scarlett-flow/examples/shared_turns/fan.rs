use super::{Record, Res, State, Translator, indexed};
use scarlett_flow::graph::Graph;
use serde_json::{Map, Value};

fn object<'a>(value: &'a Value, name: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{name} must be object"))
}

fn field<'a>(value: &'a Map<String, Value>, name: &str) -> Result<&'a Value, String> {
    value.get(name).ok_or_else(|| format!("missing {name}"))
}

pub(super) fn load(case: &Value) -> Res<(Graph, Translator)> {
    let mut normalized = case.clone();
    let actual = case
        .get("input")
        .and_then(|input| input.get("graph"))
        .and_then(|graph| graph.get("actual"))
        .ok_or_else(|| "missing input.graph.actual".to_owned())?
        .clone();
    normalized
        .get_mut("input")
        .and_then(Value::as_object_mut)
        .and_then(|input| input.get_mut("graph"))
        .ok_or_else(|| "missing input.graph".to_owned())?
        .clone_from(&actual);
    let (graph, mut translator) = super::graph::load(&normalized)?;
    translator.fan = true;
    Ok((graph, translator))
}

pub(super) fn expanded(
    actual: &Record,
    expected: &Value,
    state: &State,
    translator: &mut Translator,
) -> Res<()> {
    let Record::Expanded {
        node,
        generation,
        copies,
        items,
    } = actual
    else {
        return Err("expanded record expected".into());
    };
    let event = object(expected, "expected event")?;
    let expected_node = u32::try_from(
        field(event, "node")?
            .as_u64()
            .ok_or("expected expansion node")?,
    )
    .map_err(|_| "expected expansion node")?;
    if node.get() != expected_node {
        return Err(format!(
            "expansion node mismatch {} != {expected_node}",
            node.get()
        ));
    }
    let splice = object(field(event, "splice")?, "splice")?;
    if let Some(expected_generation) = splice.get("generation") {
        let expected_generation = expected_generation
            .as_u64()
            .ok_or("expected generation")?;
        if u64::from(*generation) != expected_generation {
            return Err(format!(
                "expansion generation mismatch {generation} != {expected_generation}"
            ));
        }
    }
    let expected_clones = field(splice, "clones")?
        .as_array()
        .ok_or("expected clones")?;
    if copies.len() != expected_clones.len() {
        return Err(format!(
            "expansion copy count mismatch {} != {}",
            copies.len(),
            expected_clones.len()
        ));
    }
    let mut next_wire = translator
        .edges
        .iter()
        .copied()
        .chain(translator.virtuals.iter().copied())
        .filter(|wire| *wire != u32::MAX)
        .max()
        .and_then(|wire| wire.checked_add(1))
        .ok_or("expansion wire id")?;
    let mut expected_items = Vec::with_capacity(expected_clones.len());
    for (copy_index, (actual_copy, expected_copy)) in
        copies.iter().zip(expected_clones.iter()).enumerate()
    {
        let clone = object(expected_copy, "clone")?;
        let expected_item = field(clone, "item")?.clone();
        expected_items.push(expected_item);
        let expected_entry = u32::try_from(field(clone, "entry")?.as_u64().ok_or("clone entry")?)
            .map_err(|_| "clone entry")?;
        let expected_nodes = field(clone, "nodes")?.as_array().ok_or("clone nodes")?;
        if actual_copy.first().map(|id| id.get()) != Some(expected_entry)
            || actual_copy.len() != expected_nodes.len()
        {
            return Err(format!("copy {copy_index} shape mismatch"));
        }
        for (node_index, (actual_node, expected_node)) in
            actual_copy.iter().zip(expected_nodes).enumerate()
        {
            let expected_id = u32::try_from(
                field(object(expected_node, "node")?, "id")?
                    .as_u64()
                    .ok_or("clone node id")?,
            )
            .map_err(|_| "clone node id")?;
            if actual_node.get() != expected_id {
                return Err(format!("copy {copy_index} node {node_index} mismatch"));
            }
            let clone_node = state
                .live()
                .graph()
                .nodes
                .get(actual_node.as_usize())
                .ok_or("clone node missing")?;
            for edge in state
                .live()
                .graph()
                .edges
                .iter()
                .filter(|edge| edge.from == *actual_node)
            {
                if edge.id.get() == u32::MAX || next_wire == u32::MAX {
                    return Err("grown edge wire overflow".into());
                }
                if translator.edges.len() <= edge.id.as_usize() {
                    translator.edges.resize(edge.id.as_usize() + 1, u32::MAX);
                }
                if translator.edges[edge.id.as_usize()] == u32::MAX {
                    translator.edges[edge.id.as_usize()] = next_wire;
                    next_wire = next_wire.checked_add(1).ok_or("grown edge wire id")?;
                }
            }
            if node_index == 0 {
                if next_wire == u32::MAX {
                    return Err("seed wire overflow".into());
                }
                let seed_wire = next_wire;
                next_wire = next_wire.checked_add(1).ok_or("seed wire id")?;
                if translator.virtuals.len() <= actual_node.as_usize() {
                    translator
                        .virtuals
                        .resize(actual_node.as_usize() + 1, u32::MAX);
                }
                translator.virtuals[actual_node.as_usize()] = seed_wire;
            }
            let expected_object = object(expected_node, "node")?;
            if clone_node.name
                != field(expected_object, "name")?
                    .as_str()
                    .ok_or("node name")?
                || clone_node.kind
                    != object(field(expected_object, "step")?, "step")?
                        .get("kind")
                        .and_then(Value::as_str)
                        .ok_or("step kind")?
                || clone_node.scope.get()
                    != u32::try_from(
                        field(expected_object, "scope")?
                            .as_u64()
                            .ok_or("node scope")?,
                    )
                    .map_err(|_| "node scope")?
            {
                return Err(format!(
                    "copy {copy_index} node {node_index} observable mismatch"
                ));
            }
            let expected_config = indexed::config(
                &translator.exprs,
                object(field(expected_object, "step")?, "step")?
                    .get("config")
                    .unwrap_or(&Value::Null),
            )?;
            if clone_node.config != expected_config {
                return Err(format!(
                    "copy {copy_index} node {node_index} config mismatch"
                ));
            }
            if clone_node.name.is_empty()
                || clone_node.scope.get() >= state.live().graph().scopes.len() as u32
            {
                return Err(format!(
                    "copy {copy_index} node {node_index} invalid growth"
                ));
            }
            let expected_routing = object(
                expected_object.get("routing").ok_or("node routing")?,
                "routing",
            )?;
            let expected_groups = field(expected_routing, "groups")?
                .as_array()
                .ok_or("routing groups")?;
            if clone_node.groups.len() != expected_groups.len() {
                return Err(format!(
                    "copy {copy_index} node {node_index} group count mismatch"
                ));
            }
            for (group_index, (actual_group, expected_group)) in
                clone_node.groups.iter().zip(expected_groups).enumerate()
            {
                let expected_group = object(expected_group, "routing group")?;
                let expected_arms = field(expected_group, "arms")?
                    .as_array()
                    .ok_or("routing arms")?;
                let actual_edges: Vec<_> = actual_group
                    .tiers
                    .iter()
                    .flat_map(|tier| tier.edges.iter().copied())
                    .collect();
                if actual_edges.len() != expected_arms.len() {
                    return Err(format!(
                        "copy {copy_index} node {node_index} group {group_index} edge count mismatch"
                    ));
                }
                for (actual_edge, expected_arm) in actual_edges.iter().zip(expected_arms) {
                    let expected_arm = object(expected_arm, "routing arm")?;
                    let edge = state
                        .live()
                        .graph()
                        .edges
                        .get(actual_edge.as_usize())
                        .ok_or("grown edge missing")?;
                    let expected_to =
                        u32::try_from(field(expected_arm, "to")?.as_u64().ok_or("edge target")?)
                            .map_err(|_| "edge target")?;
                    let expected_wire =
                        u32::try_from(field(expected_arm, "id")?.as_u64().ok_or("edge id")?)
                            .map_err(|_| "edge id")?;
                    let actual_wire = *translator
                        .edges
                        .get(actual_edge.as_usize())
                        .ok_or("grown edge wire missing")?;
                    if actual_wire != expected_wire {
                        return Err(format!(
                            "copy {copy_index} node {node_index} group {group_index} wire mismatch"
                        ));
                    }
                    if edge.from != *actual_node || edge.to.get() != expected_to {
                        return Err(format!(
                            "copy {copy_index} node {node_index} topology mismatch"
                        ));
                    }
                }
            }
        }
    }
    if *items != Value::Array(expected_items) {
        return Err("expansion items mismatch".into());
    }
    Ok(())
}
