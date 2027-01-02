use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write;

const MAX_HTML: usize = 16 * 1024 * 1024;
const PAGE: &str = r##"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>Workflow replay</title><style>
:root{color-scheme:dark}*{box-sizing:border-box}body{font:1rem/1.5 system-ui;margin:0;background:#101827;color:#eef2ff}main{max-width:90rem;margin:auto;padding:clamp(1rem,3vw,3rem)}h1{margin-bottom:.25rem}h2{overflow-wrap:anywhere}a{color:#8de5ff}a:focus-visible,summary:focus-visible,[tabindex]:focus-visible{outline:3px solid #ffe28a;outline-offset:4px}.skip{display:inline-block}header p{color:#bccbe0}.diagram{overflow:auto;border:1px solid #637693;border-radius:1rem;background:#172338;margin-block:1.5rem}.diagram svg{display:block;width:100%;min-width:40rem;height:auto}.edge{fill:none;stroke:#9baecc;stroke-width:2}.vertex rect{fill:#263d59;stroke:#91b8dd;stroke-width:2}.vertex text{fill:#f0f5ff;font:16px system-ui}.vertex:hover rect,.vertex:focus rect{fill:#375779;stroke:#ffe28a;stroke-width:3}.cards{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,24rem),1fr));gap:1rem}article{min-width:0;border:1px solid #637693;padding:1.25rem;border-radius:1rem;scroll-margin:1rem}article:target{border:3px solid #ffe28a;background:#24344d}article h2{margin-top:0}nav p{display:flex;align-items:baseline;flex-wrap:wrap;gap:.5rem}nav a{padding:.25rem .5rem;background:#20344e;border-radius:.3rem}summary{cursor:pointer;padding:.5rem 0}pre{white-space:pre-wrap;overflow-wrap:anywhere;max-height:30rem;overflow:auto;padding:1rem;background:#0c1320;border-radius:.5rem}.back{display:inline-block;margin-top:1rem}@media print{.diagram{overflow:visible}.cards{display:block}article{break-inside:avoid}}
</style><main><header><a class=skip href=#node-details>Skip diagram to node details</a><h1>Workflow replay</h1><p>Follow arrows from dependencies to their next steps. Tab to a node and press Enter to inspect it. Expand an output with Enter or Space.</p></header>"##;

fn malformed() -> sqlx::Error {
    sqlx::Error::Protocol("invalid or oversized workflow visualization".into())
}

fn text(html: &mut String, value: &str) -> Result<(), sqlx::Error> {
    let before = html.len();
    let bound = value
        .len()
        .checked_mul(5)
        .and_then(|size| before.checked_add(size))
        .ok_or_else(malformed)?;
    if bound > MAX_HTML {
        return Err(malformed());
    }
    for c in value.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            _ => html.push(c),
        }
    }
    assert!(html.len() >= before + value.len());
    assert!(html.len() <= bound);
    Ok(())
}

fn navigation(
    html: &mut String,
    graph: &scarlett_flow::graph::Graph,
    label: &str,
    ids: &[usize],
) -> Result<(), sqlx::Error> {
    assert!(ids.len() <= graph.edges.len());
    if ids.is_empty() {
        return Ok(());
    }
    write!(html, "<p>{label}:").map_err(|_| malformed())?;
    for &id in ids {
        let node = graph.nodes.get(id).ok_or_else(malformed)?;
        assert!(id < graph.nodes.len());
        write!(html, "<a href=#n{id}>").map_err(|_| malformed())?;
        text(html, &node.name)?;
        html.push_str("</a>");
    }
    html.push_str("</p>");
    Ok(())
}

fn positions(
    incoming: &[Vec<usize>],
    outgoing: &[Vec<usize>],
    stride: usize,
) -> Result<Vec<(usize, usize)>, sqlx::Error> {
    let mut remaining: Vec<_> = incoming.iter().map(Vec::len).collect();
    let mut ranks = vec![0usize; incoming.len()];
    let mut ready: VecDeque<_> = remaining
        .iter()
        .enumerate()
        .filter_map(|(id, &count)| (count == 0).then_some(id))
        .collect();
    for _ in 0..incoming.len() {
        let Some(id) = ready.pop_front() else { break };
        let rank = *ranks.get(id).ok_or_else(malformed)?;
        for &next in outgoing.get(id).ok_or_else(malformed)? {
            let next_rank = ranks.get_mut(next).ok_or_else(malformed)?;
            *next_rank = (*next_rank).max(rank + 1);
            let count = remaining.get_mut(next).ok_or_else(malformed)?;
            *count = count.checked_sub(1).ok_or_else(malformed)?;
            if *count == 0 {
                ready.push_back(next);
            }
        }
    }
    let mut slots = vec![0usize; incoming.len() + 1];
    ranks
        .into_iter()
        .map(|rank| {
            let slot = slots.get_mut(rank).ok_or_else(malformed)?;
            let point = (rank * stride + 32, *slot * 112 + 32);
            *slot += 1;
            Ok(point)
        })
        .collect()
}

fn outcome_color(status: &str) -> &'static str {
    match status {
        "success" => "#86efac",
        "partial_success" => "#fde68a",
        "failure" => "#fda4af",
        "timed_out" => "#fdba74",
        "skipped" => "#93c5fd",
        "cancelled" => "#d8b4fe",
        _ => "#cbd5e1",
    }
}

fn outcome_line(
    html: &mut String,
    id: usize,
    point: (usize, usize),
    outcome: Option<&&Value>,
    preview: bool,
) -> Result<(), sqlx::Error> {
    let (x, y) = point;
    let status = match outcome {
        Some(item) => item
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(malformed)?,
        None if preview => "Preview only",
        None => "No recorded outcome",
    };
    write!(html, "<text id=outcome{id} class=outcome x=\"{}\" y=\"{}\" fill=\"{}\" style=\"font:12px system-ui\">", x + 12, y + 84, outcome_color(status)).map_err(|_| malformed())?;
    text(html, status)?;
    if let Some(item) = outcome {
        match item.get("attempts").and_then(Value::as_u64) {
            Some(attempts) => write!(html, " · attempts {attempts}").map_err(|_| malformed())?,
            None => html.push_str(" · attempts ?"),
        }
    }
    html.push_str("</text>");
    Ok(())
}

fn legend(html: &mut String, preview: bool) -> Result<(), sqlx::Error> {
    html.push_str("<aside aria-label=\"Graph legend\"><h2>Graph legend</h2><p>Arrows show dependencies, not recorded execution paths.</p>");
    if preview {
        html.push_str(
            "<p>Preview only: no execution outcomes or attempt counts are available.</p>",
        );
    } else {
        html.push_str("<p>Node annotations show recorded status and attempts; ? means the attempt count was not recorded.</p><ul>");
        for status in [
            "success",
            "partial_success",
            "failure",
            "timed_out",
            "skipped",
            "cancelled",
            "No recorded outcome",
        ] {
            write!(
                html,
                "<li style=\"color:{}\">{status}</li>",
                outcome_color(status)
            )
            .map_err(|_| malformed())?;
        }
        html.push_str("</ul><p>No recorded outcome does not imply skipped or unexecuted.</p>");
    }
    html.push_str("</aside>");
    Ok(())
}

fn diagram(
    html: &mut String,
    graph: &scarlett_flow::graph::Graph,
    incoming: &[Vec<usize>],
    outgoing: &[Vec<usize>],
    outcomes: &BTreeMap<&str, &Value>,
    preview: bool,
) -> Result<(), sqlx::Error> {
    let node_width = graph.nodes.iter().fold(144, |width, node| {
        width.max(node.name.chars().take(21).count() * 10 + 24)
    });
    let points = positions(incoming, outgoing, node_width + 32)?;
    let (width, height) = points
        .iter()
        .fold((node_width + 64, 144), |(w, h), &(x, y)| {
            (w.max(x + node_width + 32), h.max(y + 112))
        });
    let display_width = if width <= 950 {
        width * 94 / 100
    } else {
        width
    };
    write!(html, "<section id=diagram tabindex=0 class=diagram aria-label=\"Workflow graph; scroll to explore\"><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" style=\"min-width:{display_width}px\" role=group aria-labelledby=\"graph-title graph-description\"><title id=graph-title>Workflow dependency graph</title><desc id=graph-description>Arrows show dependencies, including branches and joins. Each node links to its details below.</desc><defs><marker id=arrow viewBox=\"0 0 10 10\" refX=9 refY=5 markerWidth=7 markerHeight=7 orient=auto-start-reverse><path d=\"M 0 0 L 10 5 L 0 10 z\" fill=\"#9baecc\"/></marker></defs>").map_err(|_| malformed())?;
    for edge in &graph.edges {
        let &(x, y) = points.get(edge.from.as_usize()).ok_or_else(malformed)?;
        let &(end_x, end_y) = points.get(edge.to.as_usize()).ok_or_else(malformed)?;
        let (start_x, start_y, end_y) = (x + node_width, y + 32, end_y + 32);
        let bend = (start_x + end_x) / 2;
        write!(html, "<path class=edge data-from=n{} data-to=n{} d=\"M {start_x} {start_y} C {bend} {start_y}, {bend} {end_y}, {end_x} {end_y}\" marker-end=\"url(#arrow)\"/>", edge.from.as_usize(), edge.to.as_usize()).map_err(|_| malformed())?;
    }
    for (id, (node, &(x, y))) in graph.nodes.iter().zip(&points).enumerate() {
        write!(
            html,
            "<a class=vertex href=\"#n{id}\" tabindex=\"0\" aria-describedby=\"outcome{id}\"><title>"
        )
        .map_err(|_| malformed())?;
        text(html, &node.name)?;
        write!(html, "</title><rect x=\"{x}\" y=\"{y}\" width=\"{node_width}\" height=\"64\" rx=\"10\"/><text x=\"{}\" y=\"{}\">", x + 12, y + 38).map_err(|_| malformed())?;
        let label: String = node.name.chars().take(20).collect();
        text(html, &label)?;
        if node.name.chars().count() > 20 {
            html.push('…');
        }
        html.push_str("</text></a>");
        outcome_line(html, id, (x, y), outcomes.get(node.name.as_str()), preview)?;
    }
    html.push_str("</svg></section>");
    legend(html, preview)?;
    Ok(())
}

pub fn visualize(source: &str, report: &Value) -> Result<String, sqlx::Error> {
    render(&super::api::definition(source)?, Some(report))
}

pub fn preview(source: &str) -> Result<String, sqlx::Error> {
    render(&super::api::definition(source)?, None)
}

/// Browser rendering entry: one `checked_definition` pass, then render.
/// Failures use the typed `SourceDiagnostic` (static allowlisted reason,
/// 1-based location); render failures use a static generic reason.
pub fn preview_with_diagnostics(source: &str) -> Result<String, super::api::SourceDiagnostic> {
    let checked = super::api::checked_definition(source)?;
    render(&checked, None).map_err(|_| {
        super::api::SourceDiagnostic::new("invalid or oversized workflow visualization")
    })
}

fn render(
    checked: &scarlett_flow::CheckedGraph,
    report: Option<&Value>,
) -> Result<String, sqlx::Error> {
    let graph = checked.graph();
    let preview = report.is_none();
    let (incoming, outgoing) = adjacency(graph)?;
    let rows = outcome_rows(report)?;
    let outcomes = collect_outcomes(rows)?;
    assert!(outcomes.len() <= rows.len());
    assert_eq!(graph.nodes.len(), incoming.len());
    assert_eq!(incoming.len(), outgoing.len());
    let mut html = page_html(preview);
    diagram(&mut html, graph, &incoming, &outgoing, &outcomes, preview)?;
    write_node_cards(&mut html, graph, incoming, outgoing, &outcomes, preview)?;
    html.push_str("</section></main></html>");
    if html.len() > MAX_HTML {
        return Err(malformed());
    }
    Ok(html)
}

type Adjacency = (Vec<Vec<usize>>, Vec<Vec<usize>>);

fn adjacency(graph: &scarlett_flow::graph::Graph) -> Result<Adjacency, sqlx::Error> {
    let mut incoming = vec![Vec::new(); graph.nodes.len()];
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        let (from, to) = (edge.from.as_usize(), edge.to.as_usize());
        outgoing.get_mut(from).ok_or_else(malformed)?.push(to);
        incoming.get_mut(to).ok_or_else(malformed)?.push(from);
    }
    Ok((incoming, outgoing))
}

fn outcome_rows(report: Option<&Value>) -> Result<&[Value], sqlx::Error> {
    let rows = match report {
        Some(report) => report
            .get("outcomes")
            .and_then(Value::as_array)
            .ok_or_else(malformed)?
            .as_slice(),
        None => &[],
    };
    if rows.len() > scarlett_flow::limits::MAX_LOG_RECORDS {
        return Err(malformed());
    }
    Ok(rows)
}

fn collect_outcomes<'a>(rows: &'a [Value]) -> Result<BTreeMap<&'a str, &'a Value>, sqlx::Error> {
    let mut outcomes = BTreeMap::new();
    for item in rows {
        let name = item
            .get("node")
            .and_then(Value::as_str)
            .ok_or_else(malformed)?;
        outcomes.insert(name, item);
    }
    Ok(outcomes)
}

fn page_html(preview: bool) -> String {
    if preview {
        PAGE.replace("Workflow replay", "Workflow preflight")
            .replace(" Expand an output with Enter or Space.", "")
    } else {
        String::from(PAGE)
    }
}

fn write_node_cards(
    html: &mut String,
    graph: &scarlett_flow::graph::Graph,
    incoming: Vec<Vec<usize>>,
    outgoing: Vec<Vec<usize>>,
    outcomes: &BTreeMap<&str, &Value>,
    preview: bool,
) -> Result<(), sqlx::Error> {
    html.push_str("<section id=node-details tabindex=-1 aria-label=\"Node details\" class=cards>");
    let nodes = graph.nodes.iter().zip(incoming).zip(outgoing);
    for (id, ((node, needs), next)) in nodes.enumerate() {
        write_node_card(html, graph, id, node, &needs, &next, outcomes, preview)?;
    }
    Ok(())
}

fn write_node_card(
    html: &mut String,
    graph: &scarlett_flow::graph::Graph,
    id: usize,
    node: &scarlett_flow::graph::Node,
    needs: &[usize],
    next: &[usize],
    outcomes: &BTreeMap<&str, &Value>,
    preview: bool,
) -> Result<(), sqlx::Error> {
    write!(
        html,
        "<article id=n{id} tabindex=-1 aria-labelledby=heading{id}><h2 id=heading{id}>"
    )
    .map_err(|_| malformed())?;
    text(html, &node.name)?;
    html.push_str("</h2><nav aria-label=\"Connected nodes\">");
    navigation(html, graph, "Needs", needs)?;
    navigation(html, graph, "Next", next)?;
    html.push_str("</nav>");
    write_node_outcome(html, node, outcomes, preview)?;
    html.push_str("<a class=back href=#diagram>Back to diagram</a></article>");
    Ok(())
}

fn write_node_outcome(
    html: &mut String,
    node: &scarlett_flow::graph::Node,
    outcomes: &BTreeMap<&str, &Value>,
    preview: bool,
) -> Result<(), sqlx::Error> {
    if let Some(item) = outcomes.get(node.name.as_str()) {
        html.push_str("<details><summary>");
        text(
            html,
            item.get("status")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?,
        )?;
        html.push_str(" · output</summary><pre tabindex=0 aria-label=\"Node output\">");
        if let Some(output) = item.get("output") {
            text(html, &output.to_string())?;
        }
        html.push_str("</pre></details>");
    } else if preview {
        html.push_str("<p>Preview only: not an execution replay</p>");
    } else {
        html.push_str("<p>No recorded outcome</p>");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{positions, preview, text, visualize};
    use serde_json::json;

    const SOURCE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../scarlett-flow/examples/parallel.yaml"
    ));

    #[test]
    fn diamond_has_separate_branches_and_a_join() -> Result<(), sqlx::Error> {
        let points = positions(
            &[vec![], vec![0], vec![0], vec![1, 2]],
            &[vec![1, 2], vec![3], vec![3], vec![]],
            280,
        )?;
        assert_eq!(points, [(32, 32), (312, 32), (312, 144), (592, 32)]);
        let html = visualize(SOURCE, &json!({"outcomes": []}))?;
        for (from, to) in [(0, 1), (0, 2), (1, 3), (2, 3), (3, 4)] {
            assert!(html.contains(&format!("data-from=n{from} data-to=n{to}")));
        }
        for id in 0..5 {
            assert!(html.contains(&format!("href=\"#n{id}\" tabindex=\"0\"")));
            assert!(html.contains(&format!("<article id=n{id} tabindex=-1")));
        }
        assert!(html.contains("Needs:<a href=#n1>double</a><a href=#n2>delta</a>"));
        assert!(html.contains("No recorded outcome"));
        assert!(!html.contains("<script"));
        Ok(())
    }

    #[test]
    fn output_and_status_are_escaped_and_expandable() -> Result<(), sqlx::Error> {
        let html = visualize(
            SOURCE,
            &json!({"outcomes": [{"node": "seed", "status": "<done>&", "output": {"value": "</pre><script>alert(1)</script>"}}]}),
        )?;
        assert!(html.contains("<details><summary>&lt;done&gt;&amp; · output</summary>"));
        assert!(html.contains("&lt;/pre&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("<pre tabindex=0 aria-label=\"Node output\">"));
        assert!(!html.contains("<script>"));
        let mut escaped = String::new();
        text(&mut escaped, "<node>&名")?;
        assert_eq!(escaped, "&lt;node&gt;&amp;名");
        Ok(())
    }

    #[test]
    fn recorded_status_and_attempts_are_separate_from_node_labels() -> Result<(), sqlx::Error> {
        let html = visualize(
            SOURCE,
            &json!({"outcomes": [
                {"node": "seed", "status": "success", "attempts": 2},
                {"node": "double", "status": "failure", "attempts": 3}
            ]}),
        )?;
        assert!(html.contains("success · attempts 2</text>"));
        assert!(html.contains("failure · attempts 3</text>"));
        assert!(html.contains("fill=\"#86efac\""));
        assert!(html.contains("fill=\"#fda4af\""));
        assert!(html.contains("No recorded outcome</text>"));
        assert!(html.contains("aria-describedby=\"outcome0\""));
        assert!(html.contains("</text></a><text id=outcome0"));
        assert_eq!(html.matches("class=vertex").count(), 5);
        assert_eq!(html.matches("class=outcome").count(), 5);
        assert!(html.contains("Arrows show dependencies, not recorded execution paths."));
        assert!(html.contains("No recorded outcome does not imply skipped or unexecuted."));
        Ok(())
    }

    #[test]
    fn unknown_status_is_escaped_and_missing_attempts_are_not_invented() -> Result<(), sqlx::Error>
    {
        let html = visualize(
            SOURCE,
            &json!({"outcomes": [{"node": "seed", "status": "<custom>&"}]}),
        )?;
        assert!(html.contains("&lt;custom&gt;&amp; · attempts ?</text>"));
        assert!(!html.contains("attempts 0"));
        assert!(!html.contains("<custom>"));
        Ok(())
    }

    #[test]
    fn preview_is_preflight_without_recorded_outcomes() -> Result<(), sqlx::Error> {
        let html = preview(SOURCE)?;
        assert!(html.contains("<title>Workflow preflight</title>"));
        assert!(html.contains("<h1>Workflow preflight</h1>"));
        assert!(!html.contains("Workflow replay"));
        assert!(!html.contains("Expand an output"));
        assert!(!html.contains("scroll-behavior:smooth"));
        assert_eq!(html.matches("Preview only</text>").count(), 5);
        assert!(!html.contains("No recorded outcome"));
        assert!(!html.contains("<details>"));
        assert!(html.contains("Preview only: not an execution replay"));
        assert_eq!(html.matches("class=edge").count(), 5);
        assert_eq!(html.matches("class=vertex").count(), 5);
        Ok(())
    }

    #[test]
    fn compact_preview_scales_presentation_without_changing_geometry() -> Result<(), sqlx::Error> {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scarlett-flow/examples/structured.yaml"
        ));
        let html = preview(source)?;
        assert!(html.contains("viewBox=\"0 0 912 256\""));
        assert!(html.contains("style=\"min-width:857px\""));
        assert_eq!(html.matches("class=vertex").count(), 6);
        assert_eq!(html.matches("class=edge").count(), 6);
        assert!(html.contains("width=\"144\" height=\"64\""));
        assert!(html.contains("font:16px system-ui"));
        assert!(html.contains("font:12px system-ui"));
        let long = source.replace("id: done", "id: a_very_long_final_node_name");
        let html = preview(&long)?;
        assert!(html.contains("viewBox=\"0 0 1362 256\""));
        assert!(html.contains("style=\"min-width:1362px\""));
        assert!(html.contains("width=\"234\" height=\"64\""));
        assert!(html.contains(".diagram{overflow:auto;"));
        Ok(())
    }

    #[test]
    fn preview_with_diagnostics_reports_static_location_without_echo() {
        let error = super::preview_with_diagnostics("nodes: [secret_node: {step: noop}]")
            .err()
            .unwrap();
        let message = error.browser_message();
        assert!(message.contains("line ") && message.contains(", column "));
        assert!(!message.contains("secret_node"));
    }

    #[test]
    fn malformed_reports_are_rejected() {
        assert!(visualize(SOURCE, &json!({})).is_err());
        assert!(visualize(SOURCE, &json!({"outcomes": [{"node": "seed"}]})).is_err());
    }
}
