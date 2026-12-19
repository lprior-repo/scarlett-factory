use std::borrow::Cow;

use scarlett_core::contracts::gitlab_reference::encode_canonical_source_id;
use scarlett_core::contracts::js_json::write_js_value;
use serde_json::{Map, Value};

pub(super) const PAGE_SIZE: usize = 100;

#[derive(Default)]
pub(in crate::units::gitlab) struct Projects {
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
            if project_id.is_empty() {
                continue;
            }
            let id = encode_canonical_source_id(host, &project_id);
            let serde_json::map::Entry::Vacant(entry) = self.by_id.entry(id) else {
                continue;
            };
            let project_id = project_id.into_owned();
            let mut metadata = Map::new();
            metadata.insert("projectId".into(), Value::String(project_id));
            if let Some(path) = project.get_mut("path_with_namespace") {
                metadata.insert("projectPath".into(), path.take());
            }
            metadata.insert(
                "defaultBranch".into(),
                project
                    .get_mut("default_branch")
                    .map_or(Value::Null, Value::take),
            );
            metadata.insert("connectionId".into(), Value::String("direct".into()));
            metadata.insert("accountLabel".into(), Value::String(host.into()));
            if let Some(url) = project.get_mut("web_url") {
                metadata.insert("url".into(), url.take());
            }
            entry.insert(Value::Object(metadata));
        }
        Ok(finished)
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &str> {
        self.by_id.keys().map(String::as_str)
    }

    pub(in crate::units::gitlab) fn take_project(mut self, source_id: &str) -> Option<Value> {
        self.by_id
            .swap_remove(source_id)
            .map(|metadata| project_view(source_id.to_owned(), metadata))
    }

    pub(super) fn into_sources(self) -> Vec<Map<String, Value>> {
        self.by_id
            .into_iter()
            .map(|(id, metadata)| {
                let mut source = Map::new();
                source.insert("id".into(), Value::String(id));
                if let Some(name) = metadata.get("projectPath") {
                    source.insert("name".into(), name.clone());
                }
                source.insert("type".into(), Value::String("project".into()));
                source.insert("metadata".into(), metadata);
                source
            })
            .collect()
    }

    pub(super) fn into_json(self) -> Value {
        let projects = self
            .by_id
            .into_iter()
            .map(|(id, metadata)| project_view(id, metadata))
            .collect();
        Value::Object(Map::from_iter([(
            "projects".to_owned(),
            Value::Array(projects),
        )]))
    }
}

fn project_view(id: String, metadata: Value) -> Value {
    let mut project = Map::new();
    project.insert("id".into(), Value::String(id));
    if let Some(name) = metadata.get("projectPath") {
        project.insert("name".into(), name.clone());
    }
    if let Value::Object(mut fields) = metadata {
        fields.shift_remove("url");
        let branch = fields
            .shift_remove("defaultBranch")
            .filter(Value::is_string)
            .unwrap_or_else(|| Value::String("main".into()));
        project.extend(fields);
        project.insert("defaultBranch".into(), branch);
    }
    Value::Object(project)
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
    fn source_metadata_matches_original_repository_links_before_branch_fallback() {
        let mut original: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/gitlab-repository-link.json"
        ))
        .unwrap();
        let mut projects = Projects::default();
        assert_eq!(
            projects.add_page(Some(original["projects"].take()), "127.0.0.1:7733"),
            Ok(true)
        );
        let sources = projects.into_sources();
        assert_eq!(sources.len(), 3);
        for source in sources {
            let link = original["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| {
                    case["status"] == 201 && case["request"]["repository"]["slug"] == source["name"]
                })
                .unwrap();
            assert_eq!(
                source["metadata"],
                link["body"]["projectRepository"]["repository"]["providerMetadata"]
            );
        }
    }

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
