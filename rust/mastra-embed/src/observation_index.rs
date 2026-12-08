//! Index statements for the observation vector table, as the original
//! `@mastra/pg` `createIndex` and `createMetadataIndexes` send them.
//!
//! The fixed statements render from the templates in `observation_sql`. Metadata
//! index names come from `xxh32` of the field (the original's `hasher.h32`), so
//! they are computed here rather than recorded.

use crate::observation_sql::{ADD_NAMESPACE, CREATE_IVFFLAT, CREATE_NAMESPACE_INDEX, CREATE_TABLE};

/// Failures building an index statement.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("index name must be ASCII letters, digits or underscore: {0:?}")]
    BadName(String),
}

/// `Math.max(100, Math.min(4e3, Math.floor(Math.sqrt(size) * 2)))`: the default
/// ivfflat `lists` for a table of `row_count` rows.
pub fn ivfflat_lists(row_count: u64) -> u64 {
    let scaled = ((row_count as f64).sqrt() * 2.0).floor() as u64;
    scaled.clamp(100, 4000)
}

/// `"{name}_namespace_vector_id_idx"`, the unique namespace index name.
pub fn namespace_index_name(name: &str) -> String {
    format!("{name}_namespace_vector_id_idx")
}

/// Replaces the template placeholders: `@NAME@` (table and index base name),
/// `@NSINDEX@`, `@VECTOR@` (vector type, e.g. `public.vector`), `@DIM@`, `@LISTS@`.
pub fn render(template: &str, name: &str, vector_type: &str, dimension: u32, lists: u64) -> String {
    template
        .replace("@NSINDEX@", &namespace_index_name(name))
        .replace("@NAME@", name)
        .replace("@VECTOR@", vector_type)
        .replace("@DIM@", &dimension.to_string())
        .replace("@LISTS@", &lists.to_string())
}

/// `"{name}_md_{xxh32(field) hex}_idx"`. The original keeps at most
/// `55 - hash.length` characters of the table name before the suffix
/// (`indexName.slice(0, 55 - fieldHash.length)`).
pub fn metadata_index_name(name: &str, field: &str) -> Result<String, Error> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(Error::BadName(name.to_owned()));
    }
    let hash = format!("{:x}", xxhash_rust::xxh32::xxh32(field.as_bytes(), 0));
    let keep = 55 - hash.len();
    let base = &name[..name.len().min(keep)];
    Ok(format!("{base}_md_{hash}_idx"))
}

/// The `CREATE INDEX CONCURRENTLY` statement for one metadata field, with `'`
/// doubled in the field name as the original does.
pub fn metadata_index_statement(name: &str, field: &str) -> Result<String, Error> {
    let index = metadata_index_name(name, field)?;
    let escaped = field.replace('\'', "''");
    Ok(format!(
        "\n        CREATE INDEX CONCURRENTLY IF NOT EXISTS \"{index}\"\n        ON \"{name}\" ((metadata->>'{escaped}'))\n      "
    ))
}

/// The table, namespace, and ivfflat statements, rendered, in the original's
/// send order. Metadata index statements follow them (see `metadata_index_statement`).
pub fn create_statements(name: &str, vector_type: &str, dimension: u32, lists: u64) -> Vec<String> {
    [
        CREATE_TABLE,
        ADD_NAMESPACE,
        CREATE_NAMESPACE_INDEX,
        CREATE_IVFFLAT,
    ]
    .into_iter()
    .map(|template| render(template, name, vector_type, dimension, lists))
    .collect()
}
