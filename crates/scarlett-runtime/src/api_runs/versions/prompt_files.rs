use std::collections::BTreeMap;

use scarlett_flow::yaml_guard::{self, Document};
use serde_json::Value;

use super::{VersionError, validate_path};

const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_PROMPT_REFERENCES: usize = 128;

pub(in crate::api_runs) fn freeze(
    path: &str,
    source: String,
    load: impl FnMut(&str) -> Result<Option<String>, VersionError>,
) -> Result<String, VersionError> {
    let mut resolver = Resolver {
        path, load, prompts: BTreeMap::new(), expanded: source.len(), references: 0,
    };
    resolver.document(source, 0)
}

struct Resolver<'a, F> {
    path: &'a str,
    load: F,
    prompts: BTreeMap<String, String>,
    expanded: usize,
    references: usize,
}

impl<F: FnMut(&str) -> Result<Option<String>, VersionError>> Resolver<'_, F> {
    fn document(&mut self, source: String, depth: usize) -> Result<String, VersionError> {
        if depth > scarlett_flow::limits::MAX_NESTED_RUN_DEPTH {
            return Err(VersionError::DependencyDepthExceeded);
        }
        let Document { mut value, locations } = yaml_guard::parse(&source)
            .map_err(|source| VersionError::InvalidYaml { path: self.path.to_owned(), source })?;
        let before = self.references;
        if let Some(nodes) = value.get_mut("nodes").and_then(Value::as_object_mut) {
            for (name, node) in nodes {
                let name = name.replace('~', "~0").replace('/', "~1");
                self.node(node, &format!("/nodes/{name}"), &locations, depth)?;
            }
        }
        if let Some(steps) = value.get_mut("steps").and_then(Value::as_array_mut) {
            self.steps(steps, "/steps", &locations, depth, 0)?;
        }
        if self.references == before { return Ok(source); }
        let frozen = serde_json::to_string(&value).map_err(|error| VersionError::Invalid(error.to_string()))?;
        if frozen.len() > scarlett_flow::limits::MAX_WORKFLOW_BYTES {
            return Err(VersionError::Invalid("expanded workflow exceeds the size limit".into()));
        }
        Ok(frozen)
    }

    fn steps(&mut self, steps: &mut [Value], prefix: &str, locations: &BTreeMap<String, yaml_guard::Location>,
        depth: usize, nesting: usize) -> Result<(), VersionError> {
        if nesting > 2 { return Err(VersionError::Invalid("together nested deeper than depth 2".into())); }
        for (index, node) in steps.iter_mut().enumerate() {
            let path = format!("{prefix}/{index}");
            self.node(node, &path, locations, depth)?;
            if let Some(branches) = node.pointer_mut("/together/branches").and_then(Value::as_array_mut) {
                for (branch, body) in branches.iter_mut().enumerate() {
                    if let Some(child) = body.get_mut("steps").and_then(Value::as_array_mut) {
                        let child_path = format!("{path}/together/branches/{branch}/steps");
                        self.steps(child, &child_path, locations, depth, nesting + 1)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn node(&mut self, node: &mut Value, prefix: &str, locations: &BTreeMap<String, yaml_guard::Location>,
        depth: usize) -> Result<(), VersionError> {
        let is_model = node.get("step").and_then(Value::as_str) == Some("model");
        let inline = node.get("step").and_then(Value::as_str) == Some("workflow");
        if inline {
            let child = node.get("config")
                .and_then(Value::as_object)
                .and_then(|config| config.get("workflow"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(child) = child {
                let frozen = self.document(child, depth + 1)?;
                if let Some(config) = node.get_mut("config").and_then(Value::as_object_mut) {
                    config.insert("workflow".to_owned(), Value::String(frozen));
                }
            }
        }
        let Some(config) = node.get_mut("config").and_then(Value::as_object_mut) else { return Ok(()); };
        let Some(reference) = config.shift_remove("prompt_file") else { return Ok(()); };
        let location = format!("{prefix}/config/prompt_file");
        let at = locations.get(&location);
        let invalid = |message: &str| VersionError::InvalidYaml {
            path: self.path.to_owned(),
            source: yaml_guard::Error {
                message: message.to_owned(),
                line: at.map_or(1, |at| at.line),
                column: at.map_or(1, |at| at.column),
            },
        };
        if !is_model || config.contains_key("prompt") {
            return Err(invalid("prompt_file requires a model step without an inline prompt"));
        }
        let file = reference.as_str().ok_or_else(|| invalid("prompt_file must be a path"))?;
        validate_path(file).map_err(|_| invalid("invalid prompt_file path"))?;
        if !self.prompts.contains_key(file) {
            if self.prompts.len() == MAX_PROMPT_REFERENCES {
                return Err(invalid("too many distinct prompt files"));
            }
            let text = (self.load)(file)?.ok_or_else(|| invalid("prompt_file is missing from the workflow version"))?;
            if text.len() > MAX_PROMPT_BYTES || text.trim().is_empty() || text.contains('\0') {
                return Err(invalid("prompt_file must be nonblank text within the prompt size limit"));
            }
            let literal = text.replace("${", "\\${").replace("}}", "\\}}");
            self.prompts.insert(file.to_owned(), literal);
        }
        let literal = self.prompts.get(file).ok_or_else(|| invalid("prompt_file is missing"))?;
        self.expanded = self.expanded.saturating_add(literal.len());
        if self.expanded > scarlett_flow::limits::MAX_WORKFLOW_BYTES {
            return Err(invalid("expanded workflow exceeds the size limit"));
        }
        config.insert("prompt".to_owned(), Value::String(literal.clone()));
        self.references += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_and_parallel_prompts_share_frozen_bytes() -> Result<(), VersionError> {
        let source = r#"steps:
  - id: both
    together:
      branches:
        - label: first
          steps:
            - id: check
              step: model
              config: {prompt_file: review.txt}
        - label: second
          steps:
            - id: nested
              step: workflow
              config:
                workflow: |
                  nodes: {check: {step: model, config: {prompt_file: review.txt}}}
"#;
        let mut loads = 0;
        let frozen = freeze("workflow.yaml", source.to_owned(), |_| {
            loads += 1;
            Ok(Some(format!("revision {loads}")))
        })?;
        let document = yaml_guard::parse(&frozen).map_err(|source| VersionError::InvalidYaml { path: "workflow.yaml".into(), source })?;
        let branches = &document.value["steps"][0]["together"]["branches"];
        assert_eq!(branches[0]["steps"][0]["config"]["prompt"], "revision 1");
        let nested = branches[1]["steps"][0]["config"]["workflow"].as_str()
            .ok_or_else(|| VersionError::Invalid("inline source missing".into()))?;
        let child = yaml_guard::parse(nested).map_err(|source| VersionError::InvalidYaml { path: "child.yaml".into(), source })?;
        assert_eq!(child.value["nodes"]["check"]["config"]["prompt"], "revision 1");
        assert!(matches!(freeze("workflow.yaml", source.to_owned(), |_| Ok(None)),
            Err(VersionError::InvalidYaml { source, .. }) if source.message.contains("missing")));        Ok(())
    }
}
