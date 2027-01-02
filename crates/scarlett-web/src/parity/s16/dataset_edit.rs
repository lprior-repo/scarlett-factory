use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::{Map, Value, json};

use super::models::{Dataset, JsonObject};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DatasetEdits {
    pub name: String,
    pub description: String,
    pub input_schema: String,
    pub ground_truth_schema: String,
    pub request_context_schema: String,
    pub scorer_ids: Vec<String>,
}

impl DatasetEdits {
    pub fn from_dataset(dataset: &Dataset) -> Self {
        Self {
            name: dataset.name.clone(),
            description: dataset.description.clone().unwrap_or_default(),
            input_schema: schema_text(dataset.input_schema.as_ref()),
            ground_truth_schema: schema_text(dataset.ground_truth_schema.as_ref()),
            request_context_schema: schema_text(dataset.request_context_schema.as_ref()),
            scorer_ids: dataset.scorer_ids.clone().unwrap_or_default(),
        }
    }

    pub fn patch(&self, original: &Dataset) -> Result<Value, String> {
        if self.name.trim().is_empty() {
            return Err("Dataset name is required".to_owned());
        }
        let mut body = Map::new();
        let name = self.name.trim();
        if name != original.name {
            body.insert("name".to_owned(), json!(name));
        }
        let description = self.description.trim();
        let previous_description = original.description.as_deref().unwrap_or_default();
        if description != previous_description {
            body.insert(
                "description".to_owned(),
                if description.is_empty() {
                    Value::Null
                } else {
                    json!(description)
                },
            );
        }
        for (field, source, previous) in [
            (
                "inputSchema",
                &self.input_schema,
                original.input_schema.as_ref(),
            ),
            (
                "groundTruthSchema",
                &self.ground_truth_schema,
                original.ground_truth_schema.as_ref(),
            ),
            (
                "requestContextSchema",
                &self.request_context_schema,
                original.request_context_schema.as_ref(),
            ),
        ] {
            let schema = parse_schema(field, source)?;
            if schema.as_ref() != previous {
                body.insert(
                    field.to_owned(),
                    schema.map_or(Value::Null, |schema| Value::Object(schema)),
                );
            }
        }
        let previous_scorers = original.scorer_ids.clone().unwrap_or_default();
        if self.scorer_ids != previous_scorers {
            body.insert(
                "scorerIds".to_owned(),
                if self.scorer_ids.is_empty() {
                    Value::Null
                } else {
                    json!(self.scorer_ids)
                },
            );
        }
        Ok(Value::Object(body))
    }
}

pub fn schema_text(schema: Option<&JsonObject>) -> String {
    schema.map_or_else(String::new, |schema| {
        serde_json::to_string_pretty(schema)
            .unwrap_or_else(|_| Value::Object(schema.clone()).to_string())
    })
}

fn parse_schema(field: &str, source: &str) -> Result<Option<JsonObject>, String> {
    if source.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(source)
        .map_err(|error| format!("{field} is not valid JSON: {error}"))?;
    value
        .as_object()
        .cloned()
        .map(Some)
        .ok_or_else(|| format!("{field} must be a JSON object"))
}

pub fn scorer_options(registry: &BTreeMap<String, Value>) -> Vec<(String, String)> {
    registry
        .iter()
        .map(|(id, scorer)| {
            let name = scorer
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            (id.clone(), format!("{name} ({id})"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_patch_validates_schemas_and_preserves_explicit_clears() {
        let original = Dataset {
            name: "old".to_owned(),
            description: Some("old description".to_owned()),
            input_schema: Some(Map::from_iter([("type".to_owned(), json!("object"))])),
            scorer_ids: Some(vec!["one".to_owned()]),
            ..Dataset::default()
        };
        let edits = DatasetEdits {
            name: "old".to_owned(),
            description: String::new(),
            input_schema: String::new(),
            ground_truth_schema: "[]".to_owned(),
            request_context_schema: String::new(),
            scorer_ids: Vec::new(),
        };
        assert!(edits.patch(&original).is_err());
        let edits = DatasetEdits {
            ground_truth_schema: String::new(),
            ..edits
        };
        assert_eq!(
            edits.patch(&original).unwrap(),
            json!({"description":null,"inputSchema":null,"scorerIds":null})
        );
    }

    #[test]
    fn unchanged_dataset_fields_are_omitted() {
        let original = Dataset {
            name: "dataset".to_owned(),
            input_schema: Some(Map::from_iter([("type".to_owned(), json!("object"))])),
            ..Dataset::default()
        };
        let edits = DatasetEdits::from_dataset(&original);
        assert_eq!(edits.patch(&original).unwrap(), json!({}));
    }
}
