use crate::embed::observation_sql::{
    ADD_NAMESPACE, CREATE_IVFFLAT, CREATE_NAMESPACE_INDEX, CREATE_TABLE,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("index name must be ASCII letters, digits or underscore: {0:?}")]
    BadName(String),
}

pub fn ivfflat_lists(row_count: u64) -> u64 {
    // f64 loses integer precision above 2^53; for sqrt estimation only
    // truncation noise matters, and the clamp below bounds the result anyway.
    // Still, saturate huge inputs to the clamp maximum to keep the math exact.
    const ROW_PRECISION_LIMIT: u64 = 1 << 53;
    let scaled = if row_count > ROW_PRECISION_LIMIT {
        4000
    } else {
        ((row_count as f64).sqrt() * 2.0).floor() as u64
    };
    scaled.clamp(100, 4000)
}

pub fn namespace_index_name(name: &str) -> String {
    format!("{name}_namespace_vector_id_idx")
}

pub fn render(template: &str, name: &str, vector_type: &str, dimension: u32, lists: u64) -> String {
    template
        .replace("@NSINDEX@", &namespace_index_name(name))
        .replace("@NAME@", name)
        .replace("@VECTOR@", vector_type)
        .replace("@DIM@", &dimension.to_string())
        .replace("@LISTS@", &lists.to_string())
}

pub fn metadata_index_name(name: &str, field: &str) -> Result<String, Error> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(Error::BadName(name.to_owned()));
    }
    let hash = format!("{:x}", xxhash_rust::xxh32::xxh32(field.as_bytes(), 0));
    let keep = 55 - hash.len();
    let base = &name[..name.len().min(keep)];
    Ok(format!("{base}_md_{hash}_idx"))
}

pub fn metadata_index_statement(name: &str, field: &str) -> Result<String, Error> {
    let index = metadata_index_name(name, field)?;
    let escaped = field.replace('\'', "''");
    Ok(format!(
        "\n        CREATE INDEX CONCURRENTLY IF NOT EXISTS \"{index}\"\n        ON \"{name}\" ((metadata->>'{escaped}'))\n      "
    ))
}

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
