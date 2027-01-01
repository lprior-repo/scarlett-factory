use super::{Collector, SourceSet, read_text, walk_files};
use crate::error::Result;
use crate::source::Source;
use crate::text::{before, file_name, file_stem, line_number};
use std::path::Path;

const HANDLERS_DIR: &str = "packages/server/src/server/handlers";
const MARKER: &str = "createRoute({";
const DEFS_FILE: &str = "observability-shared.ts";
const DEFS_START: &str = "NEW_ROUTE_DEFS = {";
const DEFS_END: &str = "} as const";

pub struct RouteSite {
    pub method: String,
    pub path: String,
    pub line: usize,
}

fn quoted_after(window: &str, label: &str) -> Option<String> {
    let (_, rest) = window.split_once(label)?;
    let rest = rest.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'))?;
    let body = rest.strip_prefix(quote)?;
    let (value, _) = body.split_once(quote)?;
    Some(value.to_string())
}

pub fn parse(text: &str) -> Vec<RouteSite> {
    let mut bounds: Vec<usize> = text.match_indices(MARKER).map(|(at, _)| at).collect();
    bounds.push(text.len());
    let mut sites = Vec::new();
    for pair in bounds.windows(2) {
        let (Some(start), Some(end)) = (pair.first(), pair.get(1)) else { continue };
        let Some(window) = text.get(start + MARKER.len()..*end) else { continue };
        if let (Some(method), Some(path)) = (quoted_after(window, "method:"), quoted_after(window, "path:")) {
            sites.push(RouteSite { method, path, line: line_number(text, *start) });
        }
    }
    sites
}

pub fn parse_defs(text: &str) -> Vec<RouteSite> {
    let Some((head, rest)) = text.split_once(DEFS_START) else { return Vec::new() };
    let body = before(rest, DEFS_END);
    let base = head.matches('\n').count();
    let mut sites = Vec::new();
    let mut method: Option<String> = None;
    for (offset, line) in body.lines().enumerate() {
        let line = line.trim();
        if let Some(found) = quoted_after(line, "method:") {
            method = Some(found);
        } else if let Some(path) = quoted_after(line, "path:")
            && let Some(method) = method.take()
        {
            sites.push(RouteSite { method, path, line: base + offset + 1 });
        }
    }
    sites
}

fn push_sites(collector: &mut Collector, sites: Vec<RouteSite>, stem: &str, relative: &str) {
    for site in sites {
        let key = format!("{} {}", site.method, site.path);
        collector.push(&key, stem, &format!("{relative}:{}", site.line), "");
    }
}

pub fn extract(root: &Path) -> Result<SourceSet> {
    let mut files = Vec::new();
    walk_files(&root.join(HANDLERS_DIR), &mut files)?;
    let mut collector = Collector::new(Source::MastraRoutes);
    for file in files.iter().filter(|file| is_handler_source(file)) {
        let text = read_text(file)?;
        let stem = file_stem(file);
        let relative = file.strip_prefix(root).map_or(file.as_path(), |path| path).display().to_string();
        push_sites(&mut collector, parse(&text), &stem, &relative);
        if file_name(file) == DEFS_FILE {
            push_sites(&mut collector, parse_defs(&text), &stem, &relative);
        }
    }
    Ok(collector.finish())
}

fn is_handler_source(path: &Path) -> bool {
    let name = file_name(path);
    name.ends_with(".ts") && !name.ends_with(".test.ts") && !name.ends_with(".d.ts")
}

#[cfg(test)]
mod tests {
    use super::{parse, parse_defs};

    #[test]
    fn reads_route_definition_table() {
        let text = "x\nexport const NEW_ROUTE_DEFS = {\n  A: {\n    method: 'POST',\n    path: '/o/a',\n  },\n  B: {\n    method: 'GET',\n    path: '/o/b',\n  },\n} as const;\npath: '/late'\n";
        let sites: Vec<String> = parse_defs(text).iter().map(|s| format!("{} {} {}", s.method, s.path, s.line)).collect();
        assert_eq!(sites, vec!["POST /o/a 5", "GET /o/b 9"]);
    }

    #[test]
    fn pairs_method_with_path_of_same_route() {
        let text = "a\nexport const A = createRoute({\n  method: 'GET',\n  path: '/x/:id',\n});\nconst B = createRoute({\n  path: \"/y\",\n  method: \"POST\",\n});\n";
        let sites: Vec<String> = parse(text).iter().map(|s| format!("{} {} {}", s.method, s.path, s.line)).collect();
        assert_eq!(sites, vec!["GET /x/:id 2", "POST /y 6"]);
    }
}
