use super::{Collector, SourceSet, read_text};
use crate::error::Result;
use crate::source::Source;
use crate::text::{before, between, first_segment, or_empty};
use std::path::Path;

const RUN_API_ROUTER: &str = "apps/run-api-web/app/router.tsx";
const RUN_API_INSTALL_ROUTER: &str = "apps/run-api-web/app/install-router.tsx";
const V2_PAGES: &str = "apps/run-api-web-v2/src/shell/pages.ts";
const V2_APP: &str = "apps/run-api-web-v2/src/app.tsx";
const PLAYGROUND_APP: &str = "packages/playground/src/App.tsx";

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn component_name(line: &str) -> &str {
    let Some((_, rest)) = line.split_once("\", ") else {
        return "";
    };
    let end = rest.find([',', ')']).map_or(rest.len(), |at| at);
    rest.get(..end).map_or("", |name| name)
}

pub fn collect_run_api_router(text: &str, collector: &mut Collector) {
    let mut stack: Vec<(usize, String)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let indent = indent_of(line);
        let is_route = trimmed.starts_with("route(\"");
        let is_index = trimmed.starts_with("indexRoute(");
        if !is_route && !is_index {
            continue;
        }
        stack.retain(|(top, _)| *top < indent);
        let parent = or_empty(stack.last().map(|(_, path)| path.as_str()));
        let location = format!("{RUN_API_ROUTER}:{}", index + 1);
        if is_index {
            let component = or_empty(between(trimmed, "indexRoute(", ")"));
            let key = format!("{parent}#index");
            collector.push(&key, first_segment(parent), &location, component);
            continue;
        }
        let segment = or_empty(between(trimmed, "route(\"", "\""));
        let full = if parent.is_empty() {
            segment.to_string()
        } else {
            format!("{parent}/{segment}")
        };
        let component = component_name(trimmed);
        collector.push(&full, first_segment(&full), &location, component);
        if trimmed.ends_with('{') {
            stack.push((indent, full));
        }
    }
}

pub fn collect_install_router(text: &str, collector: &mut Collector) {
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let location = format!("{RUN_API_INSTALL_ROUTER}:{}", index + 1);
        if trimmed == "index: true," {
            collector.push("install#index", "install", &location, "InstallApp");
        } else if let Some(path) = between(trimmed, "path: \"", "\"").filter(|path| *path != "/") {
            collector.push(
                &format!("install:{path}"),
                "install",
                &location,
                "InstallApp",
            );
        }
    }
}

pub fn extract_run_api(root: &Path) -> Result<Vec<SourceSet>> {
    let mut router = Collector::new(Source::RunApiWeb);
    collect_run_api_router(&read_text(&root.join(RUN_API_ROUTER))?, &mut router);
    collect_install_router(&read_text(&root.join(RUN_API_INSTALL_ROUTER))?, &mut router);
    let mut v2 = Collector::new(Source::RunApiWebV2);
    collect_v2_pages(&read_text(&root.join(V2_PAGES))?, &mut v2);
    collect_v2_hash_routes(&read_text(&root.join(V2_APP))?, &mut v2);
    Ok(vec![router.finish(), v2.finish()])
}

pub fn collect_v2_pages(text: &str, collector: &mut Collector) {
    let Some((head, rest)) = text.split_once("routes = [") else {
        return;
    };
    let base = head.matches('\n').count();
    for (offset, line) in before(rest, "]").lines().enumerate() {
        if let Some(name) = between(line, "\"", "\"") {
            let location = format!("{V2_PAGES}:{}", base + offset + 1);
            collector.push(&format!("page:{name}"), name, &location, name);
        }
    }
}

fn hash_regex(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("/^#")?;
    let (body, _) = rest
        .split_once("/)")
        .or_else(|| rest.split_once("/.test("))?;
    Some(format!("/^#{body}/"))
}

fn hash_area(regex: &str) -> &str {
    before(regex.trim_start_matches("/^#\\/"), "\\/")
}

pub fn collect_v2_hash_routes(text: &str, collector: &mut Collector) {
    for (index, line) in text.lines().enumerate() {
        if let Some(regex) = hash_regex(line) {
            let location = format!("{V2_APP}:{}", index + 1);
            collector.push(&format!("hash:{regex}"), hash_area(&regex), &location, "");
        }
    }
}

pub fn collect_playground(text: &str, collector: &mut Collector) {
    let mut area = "shared".to_string();
    for (index, line) in text.lines().enumerate() {
        let location = format!("{PLAYGROUND_APP}:{}", index + 1);
        if line.contains("index: true") {
            collector.push("index", &area, &location, "");
        } else if let Some(path) = between(line, "path: '", "'") {
            if path.starts_with('/') {
                area = first_segment(path).to_string();
            }
            collector.push(path, &area, &location, "");
        }
    }
}

pub fn extract_playground(root: &Path) -> Result<SourceSet> {
    let mut collector = Collector::new(Source::AgentApiPlayground);
    collect_playground(&read_text(&root.join(PLAYGROUND_APP))?, &mut collector);
    Ok(collector.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(collector: Collector) -> Vec<String> {
        collector
            .finish()
            .rows
            .into_iter()
            .map(|row| row.key)
            .collect()
    }

    #[test]
    fn run_api_router_joins_parent_paths() {
        let text = "      route(\"runs/:id\", RunDetail, {\n        children: [\n          indexRoute(RunOverview),\n          route(\"stages\", RunStages),\n        ],\n      }),\n      route(\"runs\", Runs),\n";
        let mut collector = Collector::new(Source::RunApiWeb);
        collect_run_api_router(text, &mut collector);
        assert_eq!(
            keys(collector),
            vec!["runs/:id", "runs/:id#index", "runs/:id/stages", "runs"]
        );
    }

    #[test]
    fn run_api_router_keeps_leaf_routes_out_of_the_parent_path() {
        let text = "      route(\"runs/:id/terminal\", RunTerminal),\n      route(\"start\", Start),\n      route(\"runs\", Runs),\n";
        let mut collector = Collector::new(Source::RunApiWeb);
        collect_run_api_router(text, &mut collector);
        assert_eq!(keys(collector), vec!["runs/:id/terminal", "start", "runs"]);
    }

    #[test]
    fn playground_keeps_duplicate_relative_paths_distinct() {
        let text =
            "{ path: '/a', x }\n{ path: 'b' }\n{ path: '/c' }\n{ path: 'b' }\n{ index: true }\n";
        let mut collector = Collector::new(Source::AgentApiPlayground);
        collect_playground(text, &mut collector);
        let rows = collector.finish().rows;
        let shown: Vec<String> = rows
            .iter()
            .map(|r| format!("{}@{}", r.key, r.area))
            .collect();
        assert_eq!(shown, vec!["/a@a", "b@a", "/c@c", "b#2@c", "index@c"]);
    }

    #[test]
    fn v2_reads_pages_and_hash_patterns() {
        let mut collector = Collector::new(Source::RunApiWebV2);
        collect_v2_pages(
            "export const routes = [\n\t\"home\",\n\t\"runs\",\n] as const;\n",
            &mut collector,
        );
        collect_v2_hash_routes(
            "x = hash.match(/^#\\/runs\\/([^/?]+)/)?.[1];\ny = /^#\\/runs\\/[^/]+\\/pair$/.test(hash);\n",
            &mut collector,
        );
        assert_eq!(
            keys(collector),
            vec![
                "page:home",
                "page:runs",
                "hash:/^#\\/runs\\/([^/?]+)/",
                "hash:/^#\\/runs\\/[^/]+\\/pair$/"
            ]
        );
    }
}
