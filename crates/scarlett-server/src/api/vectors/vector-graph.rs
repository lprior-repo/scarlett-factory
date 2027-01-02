use super::{MAX_ID_BYTES, VectorPgError};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Expansion {
    depth: u8,
    max_neighbors: u8,
}

impl Expansion {
    pub(super) fn parse(body: &Value, seeds: i64) -> Result<Option<Self>, VectorPgError> {
        let Some(value) = body.get("graph") else { return Ok(None) };
        let invalid = || VectorPgError::new(400, "Graph retrieval requires topK 1–32, depth 1–2 and maxNeighbors 1–4");
        let graph = Self::deserialize(value).map_err(|_| invalid())?;
        if !(1..=32).contains(&seeds) || !(1..=2).contains(&graph.depth) || !(1..=4).contains(&graph.max_neighbors) {
            return Err(invalid());
        }
        Ok(Some(graph))
    }

    pub(super) fn ctes(&self, table: &str, ns: usize, condition: &str) -> String {
        let Self { depth, max_neighbors } = self;
        format!("walk(vector_id, score, depth, seed, path) AS (
            SELECT vector_id, score, 0, vector_id, ARRAY[vector_id] FROM seeds
            UNION ALL
            SELECT next.vector_id, walk.score, walk.depth + 1, walk.seed, walk.path || next.vector_id
            FROM walk
            JOIN ONLY {table} current_chunk ON current_chunk.namespace = ${ns} AND current_chunk.vector_id = walk.vector_id
            CROSS JOIN LATERAL (
                SELECT DISTINCT v.vector_id FROM (
                    SELECT part.id FROM jsonb_array_elements_text(CASE
                        WHEN jsonb_typeof(current_chunk.metadata->'linkedChunkIds') = 'array'
                        THEN (current_chunk.metadata->'linkedChunkIds')
                        ELSE '[]'::jsonb END) WITH ORDINALITY part(id, position)
                    WHERE part.position <= 32 AND octet_length(part.id) <= {MAX_ID_BYTES}
                ) edges JOIN (SELECT vector_id FROM ONLY {table} WHERE namespace = ${ns}{condition}) v
                    ON v.vector_id = edges.id
                WHERE NOT v.vector_id = ANY(walk.path)
                ORDER BY v.vector_id LIMIT {max_neighbors}
            ) next WHERE walk.depth < {depth}
        ), ranked AS MATERIALIZED (
            SELECT DISTINCT ON (vector_id) vector_id, score, depth, seed
            FROM walk ORDER BY vector_id, depth, score DESC, seed
        ),")
    }
}
