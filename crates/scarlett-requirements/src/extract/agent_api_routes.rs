use super::{Collector, SourceSet, read_text, walk_files};
use crate::error::Result;
use crate::source::Source;
use crate::text::{before, file_name, file_stem, line_number};
use std::collections::HashMap;
use std::path::Path;

const HANDLERS_DIR: &str = "packages/server/src/server/handlers";
const MARKERS: [&str; 2] = ["createRoute({", "createPublicRoute({"];
const DEFS_FILE: &str = "observability-shared.ts";
const DEFS_START: &str = "NEW_ROUTE_DEFS = {";
const DEFS_END: &str = "} as const";
const CONSTANTS_FILE: &str = "packages/server/src/server/mcp/config.ts";
const EXTRA_FILES: [(&str, &str); 3] = [
    ("packages/_internals/voice/src/routes/index.ts", "voice"),
    ("packages/server/src/server/mcp/route.ts", "mcp-builtin"),
    (
        "packages/server/src/server/mcp/descriptor.ts",
        "mcp-builtin",
    ),
];

pub struct RouteSite {
    pub method: String,
    pub path: String,
    pub line: usize,
}

pub type Constants = HashMap<String, String>;

pub fn parse_constants(text: &str) -> Constants {
    let mut constants = Constants::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("export const ") else {
            continue;
        };
        let Some((name, value)) = rest.split_once(" = '") else {
            continue;
        };
        if let Some((value, _)) = value.split_once('\'') {
            constants.insert(name.to_string(), value.to_string());
        }
    }
    constants
}

fn substitute(text: &str, constants: &Constants) -> String {
    let mut out = text.to_string();
    for (name, value) in constants {
        out = out.replace(&format!("${{{name}}}"), value);
    }
    out
}

fn value_after(window: &str, label: &str, constants: &Constants) -> Option<String> {
    let (_, rest) = window.split_once(label)?;
    let rest = rest.trim_start();
    let first = rest.chars().next()?;
    if matches!(first, '\'' | '"' | '`') {
        let body = rest.strip_prefix(first)?;
        let (value, _) = body.split_once(first)?;
        return Some(substitute(value, constants));
    }
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(rest.len(), |at| at);
    let (name, _) = rest.split_at_checked(end)?;
    constants.get(name).map(String::to_string)
}

#[cfg(test)]
fn parse(text: &str) -> Vec<RouteSite> {
    parse_with(text, &Constants::new())
}

pub fn parse_with(text: &str, constants: &Constants) -> Vec<RouteSite> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    for marker in MARKERS {
        starts.extend(text.match_indices(marker).map(|(at, _)| (at, marker.len())));
    }
    starts.sort();
    let mut sites = Vec::new();
    for (index, (start, length)) in starts.iter().enumerate() {
        let end = starts.get(index + 1).map_or(text.len(), |(next, _)| *next);
        let Some(window) = text.get(start + length..end) else {
            continue;
        };
        if let (Some(method), Some(path)) = (
            value_after(window, "method:", constants),
            value_after(window, "path:", constants),
        ) {
            sites.push(RouteSite {
                method,
                path,
                line: line_number(text, *start),
            });
        }
    }
    sites
}

pub fn parse_defs(text: &str) -> Vec<RouteSite> {
    let Some((head, rest)) = text.split_once(DEFS_START) else {
        return Vec::new();
    };
    let body = before(rest, DEFS_END);
    let base = head.matches('\n').count();
    let mut sites = Vec::new();
    let mut method: Option<String> = None;
    for (offset, line) in body.lines().enumerate() {
        let line = line.trim();
        if let Some(found) = value_after(line, "method:", &Constants::new()) {
            method = Some(found);
        } else if let Some(path) = value_after(line, "path:", &Constants::new())
            && let Some(method) = method.take()
        {
            sites.push(RouteSite {
                method,
                path,
                line: base + offset + 1,
            });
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
    let constants = parse_constants(&read_text(&root.join(CONSTANTS_FILE))?);
    let mut files = Vec::new();
    walk_files(&root.join(HANDLERS_DIR), &mut files)?;
    let mut collector = Collector::new(Source::AgentApiRoutes);
    for file in files.iter().filter(|file| is_handler_source(file)) {
        collect_file(root, file, &file_stem(file), &constants, &mut collector)?;
    }
    for (relative, area) in EXTRA_FILES {
        collect_file(root, &root.join(relative), area, &constants, &mut collector)?;
    }
    Ok(collector.finish())
}

fn collect_file(
    root: &Path,
    file: &Path,
    area: &str,
    constants: &Constants,
    collector: &mut Collector,
) -> Result<()> {
    let text = read_text(file)?;
    let relative = file
        .strip_prefix(root)
        .map_or(file, |path| path)
        .display()
        .to_string();
    push_sites(collector, parse_with(&text, constants), area, &relative);
    if file_name(file) == DEFS_FILE {
        push_sites(collector, parse_defs(&text), area, &relative);
    }
    Ok(())
}

fn is_handler_source(path: &Path) -> bool {
    let name = file_name(path);
    name.ends_with(".ts") && !name.ends_with(".test.ts") && !name.ends_with(".d.ts")
}

#[cfg(test)]
mod tests {
    use super::{parse, parse_constants, parse_defs, parse_with};

    #[test]
    fn reads_route_definition_table() {
        let text = "x\nexport const NEW_ROUTE_DEFS = {\n  A: {\n    method: 'POST',\n    path: '/o/a',\n  },\n  B: {\n    method: 'GET',\n    path: '/o/b',\n  },\n} as const;\npath: '/late'\n";
        let sites: Vec<String> = parse_defs(text)
            .iter()
            .map(|s| format!("{} {} {}", s.method, s.path, s.line))
            .collect();
        assert_eq!(sites, vec!["POST /o/a 5", "GET /o/b 9"]);
    }

    #[test]
    fn pairs_method_with_path_of_same_route() {
        let text = "a\nexport const A = createRoute({\n  method: 'GET',\n  path: '/x/:id',\n});\nconst B = createRoute({\n  path: \"/y\",\n  method: \"POST\",\n});\n";
        let sites: Vec<String> = parse(text)
            .iter()
            .map(|s| format!("{} {} {}", s.method, s.path, s.line))
            .collect();
        assert_eq!(sites, vec!["GET /x/:id 2", "POST /y 6"]);
    }

    #[test]
    fn public_routes_are_routes_too() {
        let text = "export const A = createPublicRoute({\n  method: 'GET',\n  path: '/auth/me',\n});\nexport const B = createRoute({\n  method: 'GET',\n  path: '/auth/roles',\n});\n";
        let sites: Vec<String> = parse(text)
            .iter()
            .map(|s| format!("{} {} {}", s.method, s.path, s.line))
            .collect();
        assert_eq!(sites, vec!["GET /auth/me 1", "GET /auth/roles 5"]);
    }

    #[test]
    fn constant_and_template_paths_resolve() {
        let constants = parse_constants("export const BASE = '/mcp';\nexport const N = 3;\n");
        let text = "createRoute({\n  method: 'ALL',\n  path: BASE,\n});\ncreateRoute({\n  method: 'ALL',\n  path: `${BASE}/server-card`,\n});\n";
        let sites: Vec<String> = parse_with(text, &constants)
            .iter()
            .map(|s| format!("{} {} {}", s.method, s.path, s.line))
            .collect();
        assert_eq!(sites, vec!["ALL /mcp 1", "ALL /mcp/server-card 5"]);
    }

    #[test]
    fn unresolvable_bare_path_is_not_taken_for_a_route() {
        let text = "createRoute({\n  ...def,\n  path: unknown,\n  method: 'GET',\n});\n";
        assert!(parse(text).is_empty());
    }
}
