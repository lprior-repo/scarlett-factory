use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn graph_depths(graph: &scarlett_flow::graph::Graph) -> Vec<usize> {
    let mut depths = vec![0_usize; graph.nodes.len()];
    for _ in 0..graph.nodes.len() {
        let mut changed = false;
        for edge in &graph.edges {
            let from = edge.from.as_usize();
            let to = edge.to.as_usize();
            if from < depths.len() && to < depths.len() && depths[to] < depths[from] + 1 {
                depths[to] = depths[from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    depths
}

fn normalized_direction(direction: &str) -> &str {
    match direction {
        "TB" | "BT" | "RL" => direction,
        _ => "LR",
    }
}

fn graph_positions(
    graph: &scarlett_flow::graph::Graph,
    direction: &str,
) -> (Vec<(f64, f64)>, f64, f64) {
    let direction = normalized_direction(direction);
    let depths = graph_depths(graph);
    let horizontal = !matches!(direction, "TB" | "BT");
    let reverse = matches!(direction, "BT" | "RL");
    let mut columns: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, depth) in depths.iter().enumerate() {
        columns.entry(*depth).or_default().push(index);
    }
    let mut positions = vec![(0.0_f64, 0.0_f64); graph.nodes.len()];
    for (column, (_, members)) in columns.iter().enumerate() {
        for (row, index) in members.iter().enumerate() {
            let depth = if reverse {
                columns.len().saturating_sub(column + 1)
            } else {
                column
            };
            let primary = depth as f64 * 220.0 + 60.0;
            let secondary = row as f64 * 90.0 + 60.0;
            positions[*index] = if horizontal {
                (primary, secondary)
            } else {
                (secondary, primary)
            };
        }
    }
    let width = columns.len() as f64 * 220.0 + 120.0;
    let height = columns.values().map(Vec::len).max().unwrap_or(1) as f64 * 90.0 + 120.0;
    let (width, height) = if horizontal {
        (width, height)
    } else {
        (height, width)
    };
    (positions, width, height)
}

fn graph_edges_svg(graph: &scarlett_flow::graph::Graph, positions: &[(f64, f64)]) -> String {
    let mut svg = String::new();
    for edge in &graph.edges {
        let from = edge.from.as_usize();
        let to = edge.to.as_usize();
        let (Some(from), Some(to)) = (positions.get(from), positions.get(to)) else {
            continue;
        };
        svg.push_str(&format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#888\" marker-end=\"url(#arrow)\"/>\n",
            from.0, from.1, to.0, to.1
        ));
    }
    svg
}

fn graph_nodes_svg(graph: &scarlett_flow::graph::Graph, positions: &[(f64, f64)]) -> String {
    let mut svg = String::new();
    for (node, position) in graph.nodes.iter().zip(positions) {
        let (x, y) = *position;
        svg.push_str(&format!(
            "<g><rect x=\"{}\" y=\"{}\" width=\"140\" height=\"40\" rx=\"6\" fill=\"#fff\" stroke=\"#333\"/><text x=\"{}\" y=\"{}\" font-size=\"12\" text-anchor=\"middle\">{}</text></g>\n",
            x - 70.0,
            y - 20.0,
            x,
            y + 4.0,
            escape_xml(&node.name)
        ));
    }
    svg
}

pub fn graph_svg(graph: &scarlett_flow::graph::Graph, name: &str, direction: &str) -> String {
    let (positions, width, height) = graph_positions(graph, direction);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n<title>{}</title>\n",
        escape_xml(name)
    );
    svg.push_str(&graph_edges_svg(graph, &positions));
    svg.push_str("<defs><marker id=\"arrow\" markerWidth=\"8\" markerHeight=\"8\" refX=\"7\" refY=\"3\" orient=\"auto\"><path d=\"M0,0 L0,6 L7,3 z\" fill=\"#888\"/></marker></defs>\n");
    svg.push_str(&graph_nodes_svg(graph, &positions));
    svg.push_str("</svg>\n");
    svg
}

fn quote_dot(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    )
}

pub fn graph_dot(graph: &scarlett_flow::graph::Graph, name: &str, direction: &str) -> String {
    let direction = normalized_direction(direction);
    let mut dot = format!(
        "digraph {} {{\n  rankdir={direction};\n  node [shape=box];\n",
        quote_dot(name)
    );
    for node in &graph.nodes {
        dot.push_str(&format!(
            "  {} [label={}];\n",
            quote_dot(&node.name),
            quote_dot(&node.name)
        ));
    }
    for edge in &graph.edges {
        let (Some(from), Some(to)) = (
            graph.nodes.get(edge.from.as_usize()),
            graph.nodes.get(edge.to.as_usize()),
        ) else {
            continue;
        };
        dot.push_str(&format!(
            "  {} -> {};\n",
            quote_dot(&from.name),
            quote_dot(&to.name)
        ));
    }
    dot.push_str("}\n");
    dot
}

pub fn dot_response(dot: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/vnd.graphviz; charset=utf-8")],
        Body::from(dot),
    )
        .into_response()
}

pub fn svg_response(svg: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/svg+xml")],
        Body::from(svg),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> scarlett_flow::graph::Graph {
        let source = "version: scarlett/v1\nname: example\nsteps:\n  - id: first\n    step: noop\n  - id: second\n    step: noop\n    needs: [first]\n";
        scarlett_flow::yaml::load(source)
            .expect("valid test graph")
            .graph()
            .clone()
    }

    #[test]
    fn dot_escapes_names_and_serializes_edges() {
        let graph = graph();
        let dot = graph_dot(&graph, "graph \"one\"", "sideways");
        assert!(dot.contains("digraph \"graph \\\"one\\\"\""));
        assert!(dot.contains("rankdir=LR;"));
        assert!(dot.contains("\"first\" -> \"second\";"));
    }

    #[tokio::test]
    async fn dot_response_uses_graphviz_media_type() {
        let response = dot_response("digraph run {}".to_owned());
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/vnd.graphviz; charset=utf-8"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .expect("DOT response body");
        assert_eq!(bytes.as_ref(), b"digraph run {}");
    }

    #[test]
    fn reversed_directions_swap_endpoint_positions() {
        let graph = graph();
        let (forward, _, _) = graph_positions(&graph, "LR");
        let (reverse, _, _) = graph_positions(&graph, "RL");
        assert!(forward[0].0 < forward[1].0);
        assert!(reverse[0].0 > reverse[1].0);
        let (forward, _, _) = graph_positions(&graph, "TB");
        let (reverse, _, _) = graph_positions(&graph, "BT");
        assert!(forward[0].1 < forward[1].1);
        assert!(reverse[0].1 > reverse[1].1);
    }
}
