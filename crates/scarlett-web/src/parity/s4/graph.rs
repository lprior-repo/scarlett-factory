use std::fmt::Write;

use scarlett_flow::graph::{Graph, NodeId};

use super::model::Stage;

pub const MAX_GRAPH_BYTES: usize = 1024 * 1024;
pub const MAX_GRAPH_NODES: usize = 4096;
pub const MAX_GRAPH_EDGES: usize = 16_384;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Direction {
    #[default]
    LeftRight,
    TopBottom,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LeftRight => "LR",
            Self::TopBottom => "TB",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphError(pub &'static str);

impl std::fmt::Display for GraphError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

pub fn native_dot(graph: &Graph, direction: Direction) -> Result<String, GraphError> {
    validate(graph)?;
    let ids: Vec<String> = (0..graph.nodes.len()).map(node_id).collect();
    ranks(graph, &ids)?;
    let mut output = String::new();
    writeln!(output, "digraph run {{").map_err(|_| GraphError("Could not write DOT."))?;
    writeln!(output, "  rankdir={};", direction.as_str())
        .map_err(|_| GraphError("Could not write DOT."))?;
    for (index, node) in graph.nodes.iter().enumerate() {
        writeln!(
            output,
            "  {} [label={}, kind={}];",
            quote(&node_id(index)),
            quote(&node.name),
            quote(&node.kind)
        )
        .map_err(|_| GraphError("Could not write DOT."))?;
    }
    for edge in &graph.edges {
        let from = native_node(graph, edge.from)?;
        let to = native_node(graph, edge.to)?;
        writeln!(
            output,
            "  {} -> {};",
            quote(&node_id(from)),
            quote(&node_id(to))
        )
        .map_err(|_| GraphError("Could not write DOT."))?;
    }
    output.push_str("}\n");
    if output.len() > MAX_GRAPH_BYTES {
        return Err(GraphError("The workflow graph is too large to export."));
    }
    Ok(output)
}

pub fn native_svg(
    graph: &Graph,
    stages: &[Stage],
    direction: Direction,
) -> Result<String, GraphError> {
    native_svg_inner(graph, stages, direction, None)
}

pub fn native_svg_linked(
    graph: &Graph,
    stages: &[Stage],
    direction: Direction,
    link_base: &str,
) -> Result<String, GraphError> {
    native_svg_inner(graph, stages, direction, Some(link_base))
}

fn native_svg_inner(
    graph: &Graph,
    stages: &[Stage],
    direction: Direction,
    link_base: Option<&str>,
) -> Result<String, GraphError> {
    validate(graph)?;
    let ids: Vec<String> = (0..graph.nodes.len()).map(node_id).collect();
    let ranks = ranks(graph, &ids)?;
    let columns = ranks.iter().copied().max().unwrap_or(0).saturating_add(1);
    let rows = (0..columns)
        .map(|rank| ranks.iter().filter(|candidate| **candidate == rank).count())
        .max()
        .unwrap_or(1)
        .max(1);
    let (node_width, node_height, gap_x, gap_y) = (180usize, 64usize, 48usize, 32usize);
    let (width, height) = match direction {
        Direction::LeftRight => (
            columns * (node_width + gap_x) + gap_x,
            rows * (node_height + gap_y) + gap_y,
        ),
        Direction::TopBottom => (
            rows * (node_width + gap_x) + gap_x,
            columns * (node_height + gap_y) + gap_y,
        ),
    };
    let mut slots = vec![0usize; columns];
    let mut points = Vec::with_capacity(graph.nodes.len());
    for rank in ranks {
        let slot = slots
            .get_mut(rank)
            .ok_or(GraphError("Graph rank is invalid."))?;
        points.push((*slot, rank));
        *slot += 1;
    }
    let point = |index: usize| -> Result<(usize, usize), GraphError> {
        let (slot, rank) = *points
            .get(index)
            .ok_or(GraphError("Graph node is missing."))?;
        Ok(match direction {
            Direction::LeftRight => (
                gap_x + rank * (node_width + gap_x),
                gap_y + slot * (node_height + gap_y),
            ),
            Direction::TopBottom => (
                gap_x + slot * (node_width + gap_x),
                gap_y + rank * (node_height + gap_y),
            ),
        })
    };
    let mut svg = String::new();
    write!(svg, "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" role=\"img\" aria-labelledby=\"s4-graph-title s4-graph-desc\"><title id=\"s4-graph-title\">Workflow dependency graph</title><desc id=\"s4-graph-desc\">Arrows show dependencies. Use the stage list for keyboard navigation.</desc><defs><marker id=\"s4-arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto\"><path d=\"M 0 0 L 10 5 L 0 10 z\" fill=\"currentColor\"/></marker></defs>").map_err(|_| GraphError("Could not write SVG."))?;
    for edge in &graph.edges {
        let from = native_node(graph, edge.from)?;
        let to = native_node(graph, edge.to)?;
        let (x1, y1) = point(from)?;
        let (x2, y2) = point(to)?;
        let (x1, y1, x2, y2) = match direction {
            Direction::LeftRight => (
                x1 + node_width,
                y1 + node_height / 2,
                x2,
                y2 + node_height / 2,
            ),
            Direction::TopBottom => (
                x1 + node_width / 2,
                y1 + node_height,
                x2 + node_width / 2,
                y2,
            ),
        };
        write!(svg, "<path class=\"s4-edge\" data-from=\"{}\" data-to=\"{}\" d=\"M {x1} {y1} L {x2} {y2}\" fill=\"none\" stroke=\"currentColor\" marker-end=\"url(#s4-arrow)\"/>", xml(&ids[from]), xml(&ids[to])).map_err(|_| GraphError("Could not write SVG."))?;
    }
    for (index, node) in graph.nodes.iter().enumerate() {
        let (x, y) = point(index)?;
        let stage = stages.iter().find(|stage| {
            (!stage.node_id.is_empty() && stage.node_id == node.name) || stage.name == node.name
        });
        let label = stage.map_or_else(|| node.name.clone(), Stage::label);
        let status = stage.map_or("Pending", |stage| stage_status(&stage.status));
        let link = link_base.map(|base| {
            stage.map_or_else(
                || format!("{base}/{}", super::client::encode(&node.name)),
                |stage| format!("{base}/{}", super::client::encode(&stage.id)),
            )
        });
        if let Some(href) = &link {
            write!(svg, "<a href=\"{}\">", xml(href))
                .map_err(|_| GraphError("Could not write SVG."))?;
        }
        write!(svg, "<g class=\"s4-node\" id=\"s4-node-{}\" data-stage=\"{}\" tabindex=\"0\" role=\"link\" aria-label=\"{} — {}\"><title>{}</title><rect x=\"{x}\" y=\"{y}\" width=\"{node_width}\" height=\"{node_height}\" rx=\"8\"/><text x=\"{}\" y=\"{}\">{}</text><text class=\"s4-status\" x=\"{}\" y=\"{}\">{}</text></g>", xml(&ids[index]), xml(stage.map_or(node.name.as_str(), |stage| stage.id.as_str())), xml(&label), status, xml(&label), x + 12, y + 26, xml(&label), x + 12, y + 48, status).map_err(|_| GraphError("Could not write SVG."))?;
        if link.is_some() {
            svg.push_str("</a>");
        }
    }
    svg.push_str("</svg>");
    if svg.len() > MAX_GRAPH_BYTES {
        return Err(GraphError("The workflow graph is too large to export."));
    }
    Ok(svg)
}

fn validate(graph: &Graph) -> Result<(), GraphError> {
    if graph.nodes.len() > MAX_GRAPH_NODES || graph.edges.len() > MAX_GRAPH_EDGES {
        return Err(GraphError("The workflow graph is too large to render."));
    }
    if graph.nodes.iter().any(|node| node.name.is_empty()) {
        return Err(GraphError("Graph node name is empty."));
    }
    Ok(())
}

fn native_node(graph: &Graph, id: NodeId) -> Result<usize, GraphError> {
    let index = id.as_usize();
    (index < graph.nodes.len())
        .then_some(index)
        .ok_or(GraphError("Graph edge refers to a missing node."))
}

fn node_id(index: usize) -> String {
    format!("n{index}")
}

fn ranks(graph: &Graph, ids: &[String]) -> Result<Vec<usize>, GraphError> {
    let mut incoming = vec![0usize; graph.nodes.len()];
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        let from = native_node(graph, edge.from)?;
        let to = native_node(graph, edge.to)?;
        incoming[to] += 1;
        outgoing[from].push(to);
    }
    let mut ranks = vec![0usize; graph.nodes.len()];
    let mut ready: Vec<usize> = incoming
        .iter()
        .enumerate()
        .filter_map(|(id, count)| (*count == 0).then_some(id))
        .collect();
    let mut cursor = 0;
    while cursor < ready.len() {
        let id = ready[cursor];
        cursor += 1;
        for target in &outgoing[id] {
            ranks[*target] = ranks[*target].max(ranks[id].saturating_add(1));
            incoming[*target] -= 1;
            if incoming[*target] == 0 {
                ready.push(*target);
            }
        }
    }
    if ready.len() != graph.nodes.len() || ids.len() != graph.nodes.len() {
        return Err(GraphError("Graph contains a dependency cycle."));
    }
    Ok(ranks)
}

fn quote(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    )
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn stage_status(status: &str) -> &'static str {
    match status {
        "running" => "Running",
        "retrying" => "Retrying",
        "succeeded" => "Succeeded",
        "partially_succeeded" => "Partial",
        "failed" => "Failed",
        "skipped" => "Skipped",
        "cancelled" => "Cancelled",
        _ => "Pending",
    }
}

pub fn zoom(current: u16, delta: i8, direction: Direction) -> u16 {
    let maximum = match direction {
        Direction::LeftRight => 400,
        Direction::TopBottom => 200,
    };
    let stepped = if delta > 0 {
        current.saturating_mul(5) / 4
    } else {
        current.saturating_mul(4) / 5
    };
    stepped.clamp(25, maximum)
}
