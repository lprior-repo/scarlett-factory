//! Native Rust implementations of discrete Mastra CLI, Factory, Core, and MCP value contracts.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

pub mod audit;
pub mod clickhouse_observability;
pub mod controller_catalog_cache;
pub mod controller_catalog_projection;
pub mod factory;
pub mod factory_board_run;
pub mod factory_phase_outcomes;
pub mod gateway_catalog;
pub mod pg_observability;
pub mod reasoning_identity;
pub mod vector_filter;
pub mod workflow_checkpoint;
pub mod workflow_dynamic_graph;
pub mod workflow_foreach;
pub mod workflow_journal;
pub mod workflow_mapping_template;
pub mod workflow_nested_state;
pub mod workflow_projection;
pub mod workflow_recovery;
pub mod workflow_retention;
pub mod workflow_state;
pub mod workflow_steps;
pub mod workflow_stored_steps;
pub mod workflow_write_inputs;
pub mod workspace;

/// Mastra Platform's EU region aliases.
pub fn is_eu_region(region: Option<&str>) -> bool {
    region.is_some_and(|value| {
        let value = value.trim_matches(js_whitespace);
        value.eq_ignore_ascii_case("ams")
            || value.eq_ignore_ascii_case("eu")
            || value
                .get(..7)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("europe-"))
    })
}

/// The opaque MCP task-store key, independent of any server or storage adapter.
pub fn task_key_of(task_id: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(task_id.as_bytes()))
}

fn js_whitespace(character: char) -> bool {
    matches!(character, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
