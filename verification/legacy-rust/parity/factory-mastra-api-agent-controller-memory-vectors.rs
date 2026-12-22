use std::time::Duration;

use sqlx::{PgPool, Postgres, Transaction};

const MAX_DIMENSION: i32 = 2_000;
const MAX_ID_BYTES: u16 = 1_024;
const MAX_TOP_K: u16 = 1_000;
const CATALOG_SQL: &str = r#"
SELECT ops.nspname::text
FROM pg_class t
JOIN pg_attribute embedding ON embedding.attrelid = t.oid AND embedding.attname = 'embedding'
JOIN pg_attribute ns ON ns.attrelid = t.oid AND ns.attname = 'namespace'
JOIN pg_attribute id ON id.attrelid = t.oid AND id.attname = 'vector_id'
JOIN pg_attribute meta ON meta.attrelid = t.oid AND meta.attname = 'metadata'
JOIN pg_type v ON v.oid = embedding.atttypid AND v.typname = 'vector' AND v.typtype = 'b'
JOIN pg_namespace ops ON ops.oid = v.typnamespace
JOIN pg_extension ext ON ext.extname = 'vector' AND ext.extnamespace = ops.oid
JOIN pg_operator op ON op.oprnamespace = ops.oid AND op.oprname = '<=>'
    AND op.oprleft = v.oid AND op.oprright = v.oid AND op.oprresult = 'float8'::regtype
JOIN pg_cast conversion ON conversion.castsource = 'real[]'::regtype AND conversion.casttarget = v.oid
WHERE t.oid = to_regclass($1) AND t.relkind = 'r' AND t.relpersistence = 'p'
    AND NOT t.relhasrules AND NOT t.relrowsecurity
    AND NOT EXISTS (SELECT 1 FROM pg_inherits i WHERE t.oid IN (i.inhrelid, i.inhparent))
    AND embedding.atttypmod = $2
    AND ns.atttypid = 'varchar'::regtype AND ns.atttypmod = 259 AND ns.attnotnull
    AND id.atttypid = 'text'::regtype AND id.attnotnull AND meta.atttypid = 'jsonb'::regtype
    AND NOT (embedding.attisdropped OR ns.attisdropped OR id.attisdropped OR meta.attisdropped)
    AND EXISTS (
        SELECT 1 FROM pg_index i WHERE i.indrelid = t.oid AND i.indisunique AND i.indimmediate
            AND i.indisvalid AND i.indisready AND i.indpred IS NULL AND i.indnkeyatts = 2
            AND ((i.indkey[0] = ns.attnum AND i.indkey[1] = id.attnum)
                OR (i.indkey[0] = id.attnum AND i.indkey[1] = ns.attnum)))
    AND NOT EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = t.oid AND i.indisunique
        AND i.indnkeyatts = 1 AND i.indkey[0] = id.attnum)
    AND 3 = (SELECT count(*) FROM pg_depend d WHERE d.refclassid = 'pg_extension'::regclass
        AND d.refobjid = ext.oid AND d.deptype = 'e'
        AND ((d.classid = 'pg_type'::regclass AND d.objid = v.oid)
            OR (d.classid = 'pg_operator'::regclass AND d.objid = op.oid)
            OR (d.classid = 'pg_cast'::regclass AND d.objid = conversion.oid)))
"#;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("unsupported message vector dimension")]
    Dimension,
    #[error("embedding must have the index dimension and a finite, nonzero cosine norm")]
    Embedding,
    #[error("invalid or oversized message vector scope or identifier")]
    Identifier,
    #[error("message vector top K is out of range")]
    Limit,
    #[error("requires an existing supported memory_messages table and pgvector")]
    UnsupportedStorage,
    #[error("message vector ID is already associated with a different message or scope")]
    Conflict,
    #[error("message vector database checkout timed out")]
    CheckoutTimeout,
    #[error("message vector database operation failed")]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    pub namespace: &'a str,
    pub resource_id: &'a str,
}

pub(super) struct Write<'a> {
    pub thread_id: &'a str,
    pub message_id: &'a str,
    pub vector_id: &'a str,
    pub embedding: &'a [f32],
}

#[derive(Debug, sqlx::FromRow)]
pub(super) struct Hit {
    pub vector_id: String,
    pub thread_id: String,
    pub message_id: String,
    pub score: f64,
}

pub(super) struct MessageVectors<'a> {
    pool: &'a PgPool,
    table: String,
    dimension: i32,
}

impl<'a> MessageVectors<'a> {
    pub(super) fn new(pool: &'a PgPool, dimension: usize) -> Result<Self, Error> {
        let dimension = i32::try_from(dimension)
            .ok()
            .filter(|dim| (1..=MAX_DIMENSION).contains(dim))
            .ok_or(Error::Dimension)?;
        Ok(Self {
            pool,
            table: format!("public.memory_messages_{dimension}"),
            dimension,
        })
    }

    pub(super) async fn upsert(&self, scope: Scope<'_>, write: Write<'_>) -> Result<(), Error> {
        validate_scope(scope, Some(write.thread_id))?;
        if !valid_id(write.vector_id, MAX_ID_BYTES) || !valid_id(write.message_id, MAX_ID_BYTES) {
            return Err(Error::Identifier);
        }
        self.validate_embedding(write.embedding)?;
        let (mut tx, ops) = self.begin(Operation::Write).await?;
        let table = &self.table;
        let sql = format!(
            r#"INSERT INTO {table} AS stored (namespace, vector_id, metadata, embedding)
               VALUES ($1, $2, jsonb_build_object('resource_id', $3::text, 'thread_id', $4::text,
                                                  'message_id', $5::text), $6::real[]::{ops}.vector)
               ON CONFLICT (namespace, vector_id) DO UPDATE SET embedding = excluded.embedding
               WHERE stored.namespace COLLATE pg_catalog."C" = excluded.namespace
                 AND stored.vector_id COLLATE pg_catalog."C" = excluded.vector_id
                 AND stored.metadata->'resource_id' = excluded.metadata->'resource_id'
                 AND stored.metadata->'thread_id' = excluded.metadata->'thread_id'
                 AND stored.metadata->'message_id' = excluded.metadata->'message_id'"#,
        );
        let written = sqlx::query(&sql)
            .bind(scope.namespace)
            .bind(write.vector_id)
            .bind(scope.resource_id)
            .bind(write.thread_id)
            .bind(write.message_id)
            .bind(write.embedding)
            .execute(&mut *tx)
            .await?;
        if written.rows_affected() != 1 {
            tx.rollback().await?;
            return Err(Error::Conflict);
        }
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn lookup(
        &self,
        scope: Scope<'_>,
        thread: Option<&str>,
        embedding: &[f32],
        top_k: u16,
    ) -> Result<Vec<Hit>, Error> {
        validate_scope(scope, thread)?;
        self.validate_embedding(embedding)?;
        if !(1..=MAX_TOP_K).contains(&top_k) {
            return Err(Error::Limit);
        }
        let (mut tx, ops) = self.begin(Operation::Read).await?;
        let table = &self.table;
        let sql = format!(
            r#"WITH scored AS (
                SELECT vector_id, metadata->>'thread_id' AS thread_id,
                       metadata->>'message_id' AS message_id,
                       1 - (embedding OPERATOR({ops}.<=>) $4::real[]::{ops}.vector) AS score
                FROM ONLY {table}
                WHERE namespace COLLATE pg_catalog."C" = $1
                  AND metadata->'resource_id' = to_jsonb($2::text)
                  AND ($3::text IS NULL OR metadata->'thread_id' = to_jsonb($3::text))
                  AND jsonb_typeof(metadata->'thread_id') = 'string'
                  AND jsonb_typeof(metadata->'message_id') = 'string'
                  AND octet_length(metadata->>'thread_id') BETWEEN 1 AND $6
                  AND octet_length(metadata->>'message_id') BETWEEN 1 AND $6
                  AND octet_length(vector_id) BETWEEN 1 AND $6
            ) SELECT vector_id, thread_id, message_id, score FROM scored
              WHERE score BETWEEN -1.0 AND 1.0
              ORDER BY score DESC, vector_id COLLATE pg_catalog."C" LIMIT $5"#,
        );
        let hits = sqlx::query_as(&sql)
            .bind(scope.namespace)
            .bind(scope.resource_id)
            .bind(thread)
            .bind(embedding)
            .bind(i64::from(top_k))
            .bind(i32::from(MAX_ID_BYTES))
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(hits)
    }

    async fn begin(
        &self,
        operation: Operation,
    ) -> Result<(Transaction<'a, Postgres>, String), Error> {
        let (begin, mode) = match operation {
            Operation::Read => (
                "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY",
                "ACCESS SHARE",
            ),
            Operation::Write => (
                "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE",
                "ROW EXCLUSIVE",
            ),
        };
        let mut tx = tokio::time::timeout(Duration::from_secs(2), self.pool.begin_with(begin))
            .await
            .map_err(|_| Error::CheckoutTimeout)??;
        sqlx::query(
            "SELECT pg_catalog.set_config('search_path', 'pg_catalog, pg_temp', true),
                    pg_catalog.set_config('statement_timeout', '2500ms', true),
                    pg_catalog.set_config('lock_timeout', '1000ms', true),
                    pg_catalog.set_config('idle_in_transaction_session_timeout', '5000ms', true)",
        )
        .execute(&mut *tx)
        .await?;
        let lock = format!("LOCK TABLE ONLY {} IN {mode} MODE", self.table);
        sqlx::query(&lock)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                match error.as_database_error().and_then(|db| db.code()).as_deref() {
                    Some("42P01" | "42809") => Error::UnsupportedStorage,
                    _ => error.into(),
                }
            })?;
        let ops: String = sqlx::query_scalar(CATALOG_SQL)
            .bind(&self.table)
            .bind(self.dimension)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::UnsupportedStorage)?;
        Ok((tx, format!("\"{}\"", ops.replace('"', "\"\""))))
    }

    fn validate_embedding(&self, values: &[f32]) -> Result<(), Error> {
        if i32::try_from(values.len()).ok() != Some(self.dimension) {
            return Err(Error::Embedding);
        }
        let norm_squared: f32 = values.iter().map(|value| value * value).sum();
        if !norm_squared.is_normal() {
            return Err(Error::Embedding);
        }
        Ok(())
    }
}

enum Operation {
    Read,
    Write,
}

fn valid_id(value: &str, max_bytes: u16) -> bool {
    !value.is_empty() && value.len() <= usize::from(max_bytes) && !value.contains('\0')
}

fn validate_scope(scope: Scope<'_>, thread_id: Option<&str>) -> Result<(), Error> {
    if !valid_id(scope.namespace, 255)
        || !valid_id(scope.resource_id, MAX_ID_BYTES)
        || thread_id.is_some_and(|id| !valid_id(id, MAX_ID_BYTES))
    {
        return Err(Error::Identifier);
    }
    Ok(())
}

#[cfg(test)]
#[path = "factory-mastra-api-agent-controller-memory-vectors-tests.rs"]
mod tests;
