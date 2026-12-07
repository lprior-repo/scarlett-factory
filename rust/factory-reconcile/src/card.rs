//! A work item as the integration sweeps read it: its own metadata and its work item's metadata.

use serde_json::{Map, Value};

/// A card on a factory project's board. `external_source` links an issue-backed card to its provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: String,
    pub factory_project_id: String,
    pub external_source: Option<Value>,
    pub metadata: Map<String, Value>,
    pub work_item_metadata: Map<String, Value>,
    /// The phases the card occupies on its board; a single-phase card has exactly one.
    pub stages: Vec<String>,
    /// The board the card sits on; `None` is the default `work` board.
    pub board: Option<String>,
}

impl Card {
    /// A string field of the external source, if the source is an object that carries it.
    pub fn external_source_str(&self, field: &str) -> Option<&str> {
        self.external_source.as_ref()?.get(field)?.as_str()
    }
}
