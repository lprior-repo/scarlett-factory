use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: String,
    pub factory_project_id: String,
    pub external_source: Option<Value>,
    pub metadata: Map<String, Value>,
    pub work_item_metadata: Map<String, Value>,
    pub stages: Vec<String>,
    pub board: Option<String>,
}

impl Card {
    pub fn external_source_str(&self, field: &str) -> Option<&str> {
        self.external_source.as_ref()?.get(field)?.as_str()
    }
}
