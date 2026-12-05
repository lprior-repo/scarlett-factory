//! Project pages for the direct connection. The route lists all pages before reconciling IDs.
//! Pinned Factory: GitLab `integration.js:322–339,502–520`, `routes.js:34–48`.

use std::borrow::Cow;

use mastra_contracts::gitlab_reference::encode_canonical_source_id;
use mastra_contracts::js_json::write_js_value;
use serde_json::{Map, Value};

pub(super) const PAGE_SIZE: usize = 100;

#[derive(Default)]
pub(in crate::units::gitlab) struct Projects {
    // Insertion order is response order. Keep the first occurrence of each canonical ID.
    by_id: Map<String, Value>,
}

impl Projects {
    pub(super) fn add_page(
        &mut self,
        body: Option<Value>,
        host: &str,
    ) -> Result<bool, &'static str> {
        let projects = match body {
            Some(Value::Array(projects)) => projects,
            Some(Value::Null) => return Err("Cannot read properties of null (reading 'map')"),
            None => return Err("Cannot read properties of undefined (reading 'map')"),
            Some(_) => return Err("projects.map is not a function"),
        };
        let finished = projects.len() < PAGE_SIZE;
        for mut project in projects {
            if project.is_null() {
                return Err("Cannot read properties of null (reading 'id')");
            }
            let project_id = project
                .get("id")
                .map_or(Ok(Cow::Borrowed("undefined")), scalar_string)?;
            // `gitlabProjectPayload` excludes the empty ID. It is also not a decodable source ID.
            if project_id.is_empty() {
                continue;
            }
            let id = encode_canonical_source_id(host, &project_id);
            let serde_json::map::Entry::Vacant(entry) = self.by_id.entry(id) else {
                continue;
            };
            let project_id = project_id.into_owned();
            let fields = project.as_object_mut();
            let (name, branch) = fields.map_or((None, None), |fields| {
                (
                    fields.shift_remove("path_with_namespace"),
                    fields.shift_remove("default_branch"),
                )
            });
            let mut payload = Map::new();
            payload.insert("id".to_owned(), Value::String(entry.key().clone()));
            if let Some(name) = &name {
                payload.insert("name".to_owned(), name.clone());
            }
            payload.insert("projectId".to_owned(), Value::String(project_id));
            if let Some(name) = name {
                // For a non-string `projectPath`, the original falls back to this same name.
                payload.insert("projectPath".to_owned(), name);
            }
            payload.insert(
                "connectionId".to_owned(),
                Value::String("direct".to_owned()),
            );
            payload.insert("accountLabel".to_owned(), Value::String(host.to_owned()));
            payload.insert(
                "defaultBranch".to_owned(),
                match branch {
                    Some(Value::String(branch)) => Value::String(branch),
                    _ => Value::String("main".to_owned()),
                },
            );
            entry.insert(Value::Object(payload));
        }
        Ok(finished)
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &str> {
        self.by_id.keys().map(String::as_str)
    }

    pub(in crate::units::gitlab) fn take_project(mut self, source_id: &str) -> Option<Value> {
        self.by_id.swap_remove(source_id)
    }

    pub(super) fn into_json(self) -> Value {
        let projects = self.by_id.into_values().collect();
        Value::Object(Map::from_iter([(
            "projects".to_owned(),
            Value::Array(projects),
        )]))
    }
}

fn scalar_string(value: &Value) -> Result<Cow<'_, str>, &'static str> {
    match value {
        Value::String(text) => Ok(Cow::Borrowed(text)),
        Value::Null => Ok(Cow::Borrowed("null")),
        Value::Bool(true) => Ok(Cow::Borrowed("true")),
        Value::Bool(false) => Ok(Cow::Borrowed("false")),
        Value::Object(fields) if fields.contains_key("toString") => {
            Err("Cannot convert object to primitive value")
        }
        Value::Object(_) => Ok(Cow::Borrowed("[object Object]")),
        Value::Number(_) => {
            let mut text = String::new();
            write_js_value(value, &mut text);
            Ok(Cow::Owned(text))
        }
        Value::Array(values) => {
            let mut joined = String::new();
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    joined.push(',');
                }
                if !value.is_null() {
                    joined.push_str(&scalar_string(value)?);
                }
            }
            Ok(Cow::Owned(joined))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PAGE_SIZE, Projects};
    use serde_json::{Value, json};

    #[test]
    fn full_page_requires_continuation_and_first_source_projection_wins() {
        let mut projects = Projects::default();
        let first_page = (1..=PAGE_SIZE)
            .map(|id| json!({"id": id, "path_with_namespace": format!("group/{id}")}))
            .collect();
        assert_eq!(
            projects.add_page(Some(Value::Array(first_page)), "gitlab.example"),
            Ok(false)
        );
        assert_eq!(
            projects.add_page(
                Some(json!([
                    {"id": "100", "path_with_namespace": "different", "default_branch": "stable"},
                    {"id": 101, "path_with_namespace": "group/final", "default_branch": "trunk"}
                ])),
                "gitlab.example"
            ),
            Ok(true)
        );
        assert_eq!(projects.ids().count(), 101);
        let response = projects.into_json();
        assert_eq!(
            response.pointer("/projects/99/projectPath"),
            Some(&json!("group/100"))
        );
        assert_eq!(
            response.pointer("/projects/99/defaultBranch"),
            Some(&json!("main"))
        );
        assert_eq!(
            response.pointer("/projects/100/defaultBranch"),
            Some(&json!("trunk"))
        );
    }

    #[test]
    fn project_fields_follow_js_presence_and_string_conversion() {
        let mut projects = Projects::default();
        assert_eq!(
            projects.add_page(
                Some(json!([
                    {"id": ""}, {"id": [17, null, true], "path_with_namespace": 42}, {"id": 19}
                ])),
                "gitlab.example"
            ),
            Ok(true)
        );
        let response = projects.into_json();
        assert_eq!(
            response.pointer("/projects/0/projectId"),
            Some(&json!("17,,true"))
        );
        assert_eq!(
            response.pointer("/projects/0/projectPath"),
            Some(&json!(42))
        );
        assert_eq!(
            response.pointer("/projects/1/projectId"),
            Some(&json!("19"))
        );
        assert_eq!(response.pointer("/projects/1/name"), None);
    }

    #[test]
    fn rejects_non_arrays_and_null_project_rows_at_the_right_operation() {
        let mut projects = Projects::default();
        assert_eq!(
            projects.add_page(None, "gitlab.example"),
            Err("Cannot read properties of undefined (reading 'map')")
        );
        assert_eq!(
            projects.add_page(Some(json!({})), "gitlab.example"),
            Err("projects.map is not a function")
        );
        assert_eq!(
            projects.add_page(Some(json!([null])), "gitlab.example"),
            Err("Cannot read properties of null (reading 'id')")
        );
    }
}
