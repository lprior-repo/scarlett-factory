//! Jira intake JQL construction and minimal Atlassian Document Format conversion.
//!
//! The functions intentionally mirror the original Factory helpers: JQL labels
//! are sanitized/deduplicated in order, and ADF is flattened for display rather
//! than round-tripped as a rich-text format.

use serde_json::{Value, json};

/// A project slice owned by a Jira intake binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JiraIntakeScope {
    /// Jira project id or key.
    pub project_id: String,
    /// Included labels, or `None` when this binding includes unlabeled issues.
    pub include: Option<Vec<String>>,
    /// Labels owned by older bindings and therefore excluded from this slice.
    pub exclude: Vec<String>,
}

/// Expand plain project ids into unfiltered Jira scopes.
pub fn unfiltered_jira_scopes(project_ids: &[String]) -> Vec<Value> {
    project_ids
        .iter()
        .map(|project_id| {
            json!({
                "projectId": project_id,
                "include": null,
                "exclude": []
            })
        })
        .collect()
}

/// Construct the Jira intake query, returning `None` when explicit scopes
/// contain no usable project.
pub fn build_intake_jql(
    scopes: Option<&[JiraIntakeScope]>,
    labels: Option<&[String]>,
) -> Option<String> {
    let mut clauses = Vec::new();
    if let Some(scopes) = scopes {
        let (plain, filtered) = project_clauses(scopes);
        let unique_plain = unique(plain);
        let mut project_clauses = match unique_plain.is_empty() {
            true => Vec::new(),
            false => vec![format!("project IN ({})", unique_plain.join(", "))],
        };
        project_clauses.extend(filtered);
        if project_clauses.is_empty() {
            return None;
        }
        clauses.push(if project_clauses.len() == 1 {
            project_clauses[0].clone()
        } else {
            format!("({})", project_clauses.join(" OR "))
        });
    }
    clauses.push("statusCategory != Done".to_owned());
    let narrowed = safe_labels(labels.map_or(&[], |values| values));
    if !narrowed.is_empty() {
        clauses.push(format!("labels IN ({})", narrowed.join(", ")));
    }
    Some(format!("{} ORDER BY updated DESC", clauses.join(" AND ")))
}

fn project_clauses(scopes: &[JiraIntakeScope]) -> (Vec<String>, Vec<String>) {
    scopes
        .iter()
        .filter_map(|scope| {
            let project = safe_project(&scope.project_id)?;
            let exclude = safe_labels(&scope.exclude);
            match &scope.include {
                None if exclude.is_empty() => Some((Some(project), None)),
                None => Some((
                    None,
                    Some(format!(
                        "(project = {project} AND (labels IS EMPTY OR labels NOT IN ({})))",
                        exclude.join(", ")
                    )),
                )),
                Some(include) => {
                    let include = safe_labels(include);
                    if include.is_empty() {
                        return None;
                    }
                    let older = if exclude.is_empty() {
                        String::new()
                    } else {
                        format!(" AND labels NOT IN ({})", exclude.join(", "))
                    };
                    Some((
                        None,
                        Some(format!(
                            "(project = {project} AND labels IN ({}){older})",
                            include.join(", ")
                        )),
                    ))
                }
            }
        })
        .fold(
            (Vec::new(), Vec::new()),
            |(mut plain, mut filtered), item| {
                if let Some(project) = item.0 {
                    plain.push(project);
                }
                if let Some(clause) = item.1 {
                    filtered.push(clause);
                }
                (plain, filtered)
            },
        )
}

fn safe_project(project_id: &str) -> Option<String> {
    let id = project_id.trim_matches(crate::js_whitespace);
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    if id.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(id.to_owned())
    } else {
        Some(format!("\"{id}\""))
    }
}

fn safe_labels(labels: &[String]) -> Vec<String> {
    unique(
        labels
            .iter()
            .map(|label| {
                let cleaned = label
                    .trim_matches(crate::js_whitespace)
                    .replace('"', "")
                    .replace('\\', "");
                if cleaned.is_empty() {
                    None
                } else {
                    Some(format!("\"{cleaned}\""))
                }
            })
            .flatten(),
    )
}

fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    values.into_iter().fold(Vec::new(), |mut result, value| {
        if !result.contains(&value) {
            result.push(value);
        }
        result
    })
}

/// Flatten an ADF document or fragment to the original Factory's display text.
pub fn adf_to_text(node: &Value) -> String {
    collapse_blank_lines(&render(node)).trim().to_owned()
}

/// Wrap plain text in the minimal ADF document used for Jira comments.
pub fn text_to_adf(text: &str) -> Value {
    let content = text
        .split('\n')
        .map(|line| {
            let nodes = if line.is_empty() {
                Vec::new()
            } else {
                vec![json!({"type": "text", "text": line})]
            };
            json!({"type": "paragraph", "content": nodes})
        })
        .collect::<Vec<_>>();
    json!({"type": "doc", "version": 1, "content": content})
}

fn render(node: &Value) -> String {
    let Some(object) = node.as_object() else {
        return String::new();
    };
    let node_type = object
        .get("type")
        .and_then(Value::as_str)
        .map_or("", |value| value);
    let children = object
        .get("content")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    match node_type {
        "text" => object
            .get("text")
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_owned),
        "mention" => render_mention(object.get("attrs")),
        "emoji" => attribute_string(object.get("attrs"), "shortName"),
        "inlineCard" | "blockCard" | "embedCard" => attribute_string(object.get("attrs"), "url"),
        "doc" => render_blocks(children, "\n\n"),
        "blockquote" | "panel" | "listItem" | "expand" | "nestedExpand" => {
            render_blocks(children, "\n")
        }
        "paragraph" | "heading" => render_inline(children),
        "codeBlock" => format!("```\n{}\n```", render_inline(children)),
        "bulletList" => render_list(children, "- ", "  "),
        "orderedList" => render_ordered_list(children),
        "rule" => "---".to_owned(),
        _ => render_unknown(object, children),
    }
}

fn render_blocks(nodes: &[Value], separator: &str) -> String {
    nodes
        .iter()
        .map(render)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

fn render_inline(nodes: &[Value]) -> String {
    nodes.iter().map(render).collect::<String>()
}

fn render_list(nodes: &[Value], prefix: &str, indent: &str) -> String {
    nodes
        .iter()
        .map(|item| {
            format!(
                "{prefix}{}",
                render(item).replace('\n', &format!("\n{indent}"))
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_ordered_list(nodes: &[Value]) -> String {
    nodes
        .iter()
        .enumerate()
        .map(|(index, item)| format!("{}. {}", index + 1, render(item).replace('\n', "\n   ")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_mention(attrs: Option<&Value>) -> String {
    let text = attr_value(attrs, "text").or_else(|| attr_value(attrs, "displayName"));
    let label = text
        .map_or_else(String::new, js_string)
        .trim_matches(crate::js_whitespace)
        .to_owned();
    if label.is_empty() || label.starts_with('@') {
        label
    } else {
        format!("@{label}")
    }
}

fn attribute_string(attrs: Option<&Value>, key: &str) -> String {
    attr_value(attrs, key).map_or_else(String::new, js_string)
}

fn attr_value<'a>(attrs: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    attrs
        .and_then(|value| value.get(key))
        .filter(|value| !value.is_null())
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                if value.is_null() {
                    String::new()
                } else {
                    js_string(value)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn render_unknown(object: &serde_json::Map<String, Value>, children: &[Value]) -> String {
    if let Some(text) = object.get("text") {
        let truthy = match text {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
            Value::String(value) => !value.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        };
        if truthy {
            return js_string(text);
        }
    }
    if children.is_empty() {
        String::new()
    } else {
        render_blocks(children, "\n")
    }
}

fn collapse_blank_lines(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut newlines = 0usize;
    text.chars().for_each(|character| {
        if character == '\n' {
            newlines = newlines.saturating_add(1);
            if newlines <= 2 {
                output.push(character);
            }
        } else {
            newlines = 0;
            output.push(character);
        }
    });
    output
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use std::io;

    use super::{
        JiraIntakeScope, adf_to_text, build_intake_jql, text_to_adf, unfiltered_jira_scopes,
    };

    #[test]
    fn matches_original_jira_jql_and_adf_outputs() -> Result<(), Box<dyn std::error::Error>> {
        for (line_number, line) in include_str!("../parity/jira_jql_adf_original.jsonl")
            .lines()
            .enumerate()
        {
            let case: Value = serde_json::from_str(line)?;
            let op = case
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| io::Error::other("missing op"))?;
            let input = match op {
                "jql" => run_jql(&case)?,
                "unfiltered" => {
                    let ids = case
                        .get("projectIds")
                        .and_then(Value::as_array)
                        .ok_or_else(|| io::Error::other("missing projectIds"))?;
                    let ids = ids
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .map(str::to_owned)
                                .ok_or_else(|| io::Error::other("non-string project id"))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Value::Array(unfiltered_jira_scopes(&ids))
                }
                "adf" => Value::String(adf_to_text(
                    case.get("node")
                        .ok_or_else(|| io::Error::other("missing node"))?,
                )),
                "text" => text_to_adf(
                    case.get("text")
                        .and_then(Value::as_str)
                        .ok_or_else(|| io::Error::other("missing text"))?,
                ),
                _ => {
                    return Err(io::Error::other(format!(
                        "unknown operation on line {}",
                        line_number + 1
                    ))
                    .into());
                }
            };
            let expected = case
                .get("output")
                .ok_or_else(|| io::Error::other("missing output"))?;
            assert_eq!(input, *expected, "original case {}", line_number + 1);
        }
        Ok(())
    }

    fn run_jql(case: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        let scopes = case
            .get("scopes")
            .and_then(Value::as_array)
            .map(|scopes| {
                scopes
                    .iter()
                    .map(parse_scope)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let labels = case
            .get("labels")
            .and_then(Value::as_array)
            .map(|values| parse_strings(values))
            .transpose()?;
        Ok(build_intake_jql(scopes.as_deref(), labels.as_deref())
            .map_or(Value::Null, Value::String))
    }

    fn parse_scope(value: &Value) -> Result<JiraIntakeScope, io::Error> {
        let project_id = value
            .get("projectId")
            .and_then(Value::as_str)
            .ok_or_else(|| io::Error::other("missing projectId"))?
            .to_owned();
        let include = match value.get("include") {
            Some(Value::Array(values)) => Some(parse_strings(values)?),
            _ => None,
        };
        let exclude = value
            .get("exclude")
            .and_then(Value::as_array)
            .map(|values| parse_strings(values))
            .transpose()?;
        let exclude = match exclude {
            Some(values) => values,
            None => Vec::new(),
        };
        Ok(JiraIntakeScope {
            project_id,
            include,
            exclude,
        })
    }

    fn parse_strings(values: &[Value]) -> Result<Vec<String>, io::Error> {
        values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| io::Error::other("non-string label"))
            })
            .collect()
    }

    #[test]
    fn plain_text_split_preserves_trailing_and_blank_paragraphs()
    -> Result<(), Box<dyn std::error::Error>> {
        let actual = text_to_adf("one\n\ntwo\n");
        let expected: Value = serde_json::from_str(
            r#"{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"one"}]},{"type":"paragraph","content":[]},{"type":"paragraph","content":[{"type":"text","text":"two"}]},{"type":"paragraph","content":[]}]}"#,
        )?;
        assert_eq!(actual, expected);
        Ok(())
    }
}
