use super::{Collector, SourceSet, read_text};
use crate::error::Result;
use crate::source::Source;
use crate::text::before;
use std::path::Path;

const API_FILE: &str = "docs/public/api-reference/run-api-api.yaml";
const METHODS: [&str; 7] = ["get", "post", "put", "patch", "delete", "head", "options"];

pub struct Operation {
    method: String,
    path: String,
    line: usize,
    operation_id: String,
    tag: String,
}

fn method_of(line: &str) -> Option<&'static str> {
    let name = line.strip_prefix("    ")?.strip_suffix(':')?;
    METHODS.into_iter().find(|method| *method == name)
}

fn path_of(line: &str) -> Option<String> {
    let text = line.strip_prefix("  /")?.strip_suffix(':')?;
    Some(format!("/{text}"))
}

fn first_tag(value: &str) -> String {
    before(
        value.trim().trim_start_matches('[').trim_end_matches(']'),
        ",",
    )
    .trim()
    .to_string()
}

pub fn parse(text: &str) -> Vec<Operation> {
    let mut operations: Vec<Operation> = Vec::new();
    let mut in_paths = false;
    let mut path = String::new();
    for (index, line) in text.lines().enumerate() {
        if line.starts_with("paths:") {
            in_paths = true;
            continue;
        }
        if in_paths && line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            break;
        }
        if !in_paths {
            continue;
        }
        if let Some(found) = path_of(line) {
            path = found;
        } else if let Some(method) = method_of(line) {
            operations.push(Operation {
                method: method.to_ascii_uppercase(),
                path: path.to_string(),
                line: index + 1,
                operation_id: String::new(),
                tag: String::new(),
            });
        } else if let Some(last) = operations.last_mut() {
            if let Some(id) = line.strip_prefix("      operationId:") {
                last.operation_id = id.trim().to_string();
            } else if let Some(tags) = line.strip_prefix("      tags:") {
                last.tag = first_tag(tags);
            }
        }
    }
    operations
}

pub fn extract(root: &Path) -> Result<SourceSet> {
    let text = read_text(&root.join(API_FILE))?;
    let mut collector = Collector::new(Source::RunApiApi);
    for operation in parse(&text) {
        let key = format!("{} {}", operation.method, operation.path);
        let location = format!("{API_FILE}:{}", operation.line);
        collector.push(&key, &operation.tag, &location, &operation.operation_id);
    }
    Ok(collector.finish())
}

#[cfg(test)]
mod tests {
    use super::parse;

    const SAMPLE: &str = "openapi: x\npaths:\n  /:\n    get:\n      operationId: getRoot\n      tags: [Discovery]\n  /runs/{id}:\n    parameters: []\n    delete:\n      operationId: dropRun\n      tags: [Runs, Other]\ncomponents:\n  /fake:\n    get:\n";

    #[test]
    fn reads_method_path_id_and_first_tag() {
        let ops = parse(SAMPLE);
        let shown: Vec<String> = ops
            .iter()
            .map(|o| {
                format!(
                    "{} {} {} {} {}",
                    o.method, o.path, o.operation_id, o.tag, o.line
                )
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                "GET / getRoot Discovery 4",
                "DELETE /runs/{id} dropRun Runs 9"
            ]
        );
    }
}
