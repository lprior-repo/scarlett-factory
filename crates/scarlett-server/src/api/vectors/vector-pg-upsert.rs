use std::collections::BTreeMap;

use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{Checkout, IndexName, LockMode, MAX_ID_BYTES, VectorPgConfig, VectorPgError, VectorPgStore, index_name, qualified, within_budget};

const MAX_BATCH_ROWS: usize = 4096;
const WRITE_CHUNK_ROWS: usize = 256;

impl VectorPgStore {
    pub async fn upsert(&self, body: &Value) -> Result<Value, VectorPgError> {
        let name = self.index_name(index_name(body)?)?;
        let batch = Upsert::parse(body, &self.config)?;
        within_budget(async {
            let mut conn = Checkout::start(&self.pool).await?;
            let mut tx = conn.begin().await?;
            let state = self.require_index(&mut tx, &name, LockMode::Write).await?;
            batch.check_dimensions(name.logical, state.dimension)?;
            let mut unique = BTreeMap::new();
            for (position, id) in batch.ids.iter().enumerate() {
                unique.insert(id.as_str(), position);
            }
            self.check_capacity(&mut tx, &name, unique.keys().copied().collect())
                .await?;
            let entries: Vec<_> = unique.into_iter().collect();
            for chunk in entries.chunks(WRITE_CHUNK_ROWS) {
                self.write_chunk(&mut tx, &name, &batch, chunk).await?;
            }
            tx.commit().await?;
            conn.committed = true;
            Ok(json!({"ids": batch.ids}))
        })
        .await
    }

    async fn check_capacity(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        ids: Vec<&str>,
    ) -> Result<(), VectorPgError> {
        let table = &name.table;
        let sql = format!("SELECT count(*) FROM unnest($1::text[]) AS incoming(id)
            WHERE NOT EXISTS (SELECT 1 FROM ONLY {table} WHERE namespace = $2 AND vector_id = incoming.id)");
        let additions: i64 = sqlx::query_scalar(&sql)
            .bind(ids)
            .bind(&self.config.namespace)
            .fetch_one(&mut *conn)
            .await?;
        if additions == 0 {
            return Ok(());
        }
        let remaining = self.config.max_rows - additions;
        if remaining >= 0 {
            let sql =
                format!("SELECT count(*) FROM (SELECT 1 FROM ONLY {table} LIMIT $1) AS existing");
            let count: i64 = sqlx::query_scalar(&sql)
                .bind(remaining + 1)
                .fetch_one(conn)
                .await?;
            if count <= remaining {
                return Ok(());
            }
        }
        Err(VectorPgError::new(
            500,
            format!(
                "Upsert into index {} would exceed configured row maximum {}.",
                name.logical, self.config.max_rows
            ),
        ))
    }

    async fn write_chunk(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        batch: &Upsert<'_>,
        chunk: &[(&str, usize)],
    ) -> Result<(), VectorPgError> {
        let ty = qualified(&self.extension, "vector");
        let table = &name.table;
        let sql = format!("WITH incoming AS MATERIALIZED (
            SELECT id, vector, meta::jsonb AS metadata FROM unnest($1::text[], $2::text[], $3::text[]) AS i(id, vector, meta)
        ) INSERT INTO {table} (vector_id, embedding, metadata, namespace)
          SELECT id, vector::{ty}, metadata, $4 FROM incoming
          WHERE NOT EXISTS (SELECT 1 FROM incoming WHERE octet_length(convert_to(metadata::text, 'UTF8')) > $5)
          ON CONFLICT (namespace, vector_id) DO UPDATE SET embedding = EXCLUDED.embedding, metadata = EXCLUDED.metadata");
        let (ids, vectors, meta) = batch.chunk(chunk)?;
        let result = sqlx::query(&sql)
            .bind(ids)
            .bind(vectors)
            .bind(meta)
            .bind(&self.config.namespace)
            .bind(self.config.max_metadata_bytes)
            .execute(conn)
            .await?;
        if usize::try_from(result.rows_affected()).ok() != Some(chunk.len()) {
            return Err(VectorPgError::new(
                500,
                format!(
                    "Metadata payload exceeds configured maximum {} bytes.",
                    self.config.max_metadata_bytes
                ),
            ));
        }
        Ok(())
    }
}

fn vector_dimension(vector: &Value, max_dimension: i64) -> Option<usize> {
    let entries = vector.as_array()?;
    let dim = i64::try_from(entries.len()).ok()?;
    (dim > 0
        && dim <= max_dimension
        && entries.iter().all(|value| {
            value
                .as_f64()
                .is_some_and(|number| (number as f32).is_finite())
        }))
    .then_some(entries.len())
}

struct Upsert<'a> {
    ids: Vec<String>,
    vectors: &'a [Value],
    metadata: Option<Vec<String>>,
}

type ChunkArgs<'ids, 'meta> = (Vec<&'ids str>, Vec<String>, Vec<&'meta str>);

impl<'a> Upsert<'a> {
    fn parse(body: &'a Value, config: &VectorPgConfig) -> Result<Self, VectorPgError> {
        let invalid_batch = || VectorPgError::new(400, "Invalid vector upsert batch");
        let vectors = body["vectors"]
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or_else(invalid_batch)?;
        if vectors.len() > MAX_BATCH_ROWS {
            return Err(VectorPgError::new(
                413,
                "Vector upsert exceeds the batch row budget",
            ));
        }
        if vectors
            .iter()
            .any(|vector| vector_dimension(vector, config.max_dimension).is_none())
        {
            return Err(VectorPgError::new(
                400,
                "Invalid upsert vector or configured maximum dimension exceeded",
            ));
        }
        let metadata = body
            .get("metadata")
            .filter(|value| value.as_array().is_none_or(|items| !items.is_empty()))
            .map(|value| {
                value
                    .as_array()
                    .filter(|items| items.len() == vectors.len())
                    .ok_or_else(invalid_batch)?
                    .iter()
                    .map(|item| {
                        if !item.is_object() {
                            return Err(invalid_batch());
                        }
                        let text = item.to_string();
                        if i64::try_from(text.len())
                            .map_or(true, |len| len > config.max_metadata_bytes)
                        {
                            return Err(VectorPgError::new(
                                500,
                                format!(
                                    "Metadata payload exceeds configured maximum {} bytes.",
                                    config.max_metadata_bytes
                                ),
                            ));
                        }
                        Ok(text)
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let ids = match body.get("ids") {
            Some(value) => value
                .as_array()
                .filter(|ids| ids.len() == vectors.len())
                .ok_or_else(invalid_batch)?
                .iter()
                .map(|id| {
                    id.as_str()
                        .filter(|id| id.len() <= MAX_ID_BYTES && !id.contains('\0'))
                        .map(str::to_owned)
                        .ok_or_else(|| VectorPgError::new(500, "Invalid or oversized vector ID"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => (0..vectors.len())
                .map(|_| uuid::Uuid::new_v4().to_string())
                .collect(),
        };
        Ok(Self {
            ids,
            vectors,
            metadata,
        })
    }

    fn check_dimensions(&self, index: &str, dim: usize) -> Result<(), VectorPgError> {
        if let Some(actual) = self
            .vectors
            .iter()
            .filter_map(Value::as_array)
            .map(Vec::len)
            .find(|len| *len != dim)
        {
            return Err(VectorPgError::new(
                400,
                format!(
                    "Vector dimension mismatch: Index \"{index}\" expects {dim} dimensions but got {actual} dimensions. Either use a matching embedding model or delete and recreate the index with the new dimension."
                ),
            ));
        }
        Ok(())
    }

    fn chunk<'ids>(
        &self,
        chunk: &[(&'ids str, usize)],
    ) -> Result<ChunkArgs<'ids, '_>, VectorPgError> {
        let invalid = || VectorPgError::new(500, "Invalid vector batch position");
        let mut ids = Vec::with_capacity(chunk.len());
        let mut vectors = Vec::with_capacity(chunk.len());
        let mut meta = Vec::with_capacity(chunk.len());
        for (id, position) in chunk.iter().copied() {
            ids.push(id);
            vectors.push(self.vectors.get(position).ok_or_else(invalid)?.to_string());
            meta.push(match &self.metadata {
                Some(items) => items.get(position).ok_or_else(invalid)?.as_str(),
                None => "{}",
            });
        }
        Ok((ids, vectors, meta))
    }
}
