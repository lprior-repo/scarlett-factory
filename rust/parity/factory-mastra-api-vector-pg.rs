use std::sync::atomic::{AtomicBool, Ordering};

use sqlx::{Acquire, PgConnection, PgPool, Row};
use serde_json::{Value, json};

#[path = "factory-mastra-api-vector-pg-filter.rs"]
pub mod filter;
use filter::{FilterBind, build_filter_query, translate_filter};

#[derive(Clone, Debug)]
pub struct VectorPgError {
    pub status: u16,
    pub message: String,
}

impl VectorPgError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }
}

#[derive(Clone, Debug)]
pub struct VectorPgConfig {
    pub store_name: String,
    pub namespace: String,
    pub schema: String,
    pub max_dimension: i64,
    pub max_rows: i64,
    pub max_top_k: i64,
    pub max_metadata_bytes: usize,
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn parse_identifier(name: &str, label: &str) -> Result<String, VectorPgError> {
    if name.len() > 63 {
        return Err(VectorPgError::new(
            500,
            format!("Invalid {label}: {name}. Must start with a letter or underscore, contain only letters, numbers, or underscores, and be at most 63 characters long."),
        ));
    }
    if !is_identifier(name) {
        return Err(VectorPgError::new(500, format!("Invalid {label} format")));
    }
    Ok(name.to_owned())
}

fn parse_positive_cap(name: &str, default: i64) -> Result<i64, VectorPgError> {
    let Some(raw) = env_var(name) else {
        return Ok(default);
    };
    let parsed: i64 = raw.trim().parse().map_err(|_| {
        VectorPgError::new(500, format!("Environment variable {name} must be a positive integer, got '{raw}'."))
    })?;
    if parsed <= 0 {
        return Err(VectorPgError::new(
            500,
            format!("Environment variable {name} must be a positive integer, got '{raw}'."),
        ));
    }
    Ok(parsed)
}

fn parse_metadata_cap(name: &str, default: usize) -> Result<usize, VectorPgError> {
    let Some(raw) = env_var(name) else {
        return Ok(default);
    };
    let parsed: usize = raw.trim().parse().map_err(|_| {
        VectorPgError::new(500, format!("Environment variable {name} must be a positive integer, got '{raw}'."))
    })?;
    if parsed == 0 {
        return Err(VectorPgError::new(
            500,
            format!("Environment variable {name} must be a positive integer, got '{raw}'."),
        ));
    }
    Ok(parsed)
}

impl VectorPgConfig {
    pub fn from_env() -> Result<Option<Self>, VectorPgError> {
        let Some(store_name_raw) = env_var("SCARLETT_VECTOR_STORE_NAME") else {
            return Ok(None);
        };
        let store_name = parse_identifier(&store_name_raw, "vector store name")?;
        let namespace = match env_var("SCARLETT_VECTOR_NAMESPACE") {
            Some(namespace) => {
                if namespace.len() > 255 || namespace.contains('"') || namespace.chars().any(|c| c.is_control()) {
                    return Err(VectorPgError::new(
                        500,
                        format!("Invalid vector namespace: {namespace}. Must be at most 255 bytes without quotes or control characters."),
                    ));
                }
                namespace
            }
            None => "default".to_owned(),
        };
        let schema = match env_var("SCARLETT_VECTOR_SCHEMA") {
            Some(schema) => parse_identifier(&schema, "vector schema")?,
            None => "public".to_owned(),
        };
        let max_dimension = parse_positive_cap("SCARLETT_VECTOR_MAX_DIMENSION", 2000)?;
        let max_rows = parse_positive_cap("SCARLETT_VECTOR_MAX_ROWS", 1_000_000)?;
        let max_top_k = parse_positive_cap("SCARLETT_VECTOR_MAX_TOP_K", 1000)?;
        let max_metadata_bytes = parse_metadata_cap("SCARLETT_VECTOR_MAX_METADATA_BYTES", 65_536)?;
        Ok(Some(Self {
            store_name,
            namespace,
            schema,
            max_dimension,
            max_rows,
            max_top_k,
            max_metadata_bytes,
        }))
    }
}

fn quote_ident(name: &str) -> String {
    format!("\"{name}\"")
}

fn qualified_table(schema: &str, table: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(table))
}

fn format_vector_value(value: f64) -> String {
    serde_json::Number::from_f64(value)
        .map(|number| number.to_string())
        .unwrap_or_else(|| value.to_string())
}

fn format_vector_literal(vector: &[f64]) -> String {
    format!(
        "[{}]",
        vector
            .iter()
            .map(|value| format_vector_value(*value))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn opclass_for_metric(metric: &str) -> &'static str {
    match metric {
        "euclidean" => "vector_l2_ops",
        "dotproduct" => "vector_ip_ops",
        _ => "vector_cosine_ops",
    }
}

fn metric_for_opclass(opclass: Option<&str>) -> &'static str {
    let Some(opclass) = opclass else {
        return "cosine";
    };
    if opclass.contains("hamming") || opclass.contains("jaccard") {
        return "hamming";
    }
    if opclass.contains("l2") {
        return "euclidean";
    }
    if opclass.contains("ip") {
        return "dotproduct";
    }
    "cosine"
}

const EMBEDDING_DIM_SQL: &str = "SELECT a.atttypmod AS dim FROM pg_attribute a WHERE a.attrelid = to_regclass($1) AND a.attname = 'embedding' AND a.attnum > 0 AND NOT a.attisdropped LIMIT 1";

const INDEX_CONFIG_SQL: &str = "SELECT am.amname AS index_type, op.opcname AS opclass FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_am am ON am.oid = c.relam JOIN pg_opclass op ON op.oid = i.indclass[0] WHERE i.indrelid = to_regclass($1) AND c.relname = $2 LIMIT 1";

const NAMESPACE_STATE_SQL: &str = "SELECT EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = 'vector_id' AND attnum > 0 AND NOT attisdropped) AS has_vector_id, EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = 'namespace' AND attnum > 0 AND NOT attisdropped) AS has_namespace, EXISTS(SELECT 1 FROM pg_index i WHERE i.indrelid = to_regclass($1) AND i.indisunique AND (SELECT array_agg(a.attname::text ORDER BY a.attname::text) FROM pg_attribute a WHERE a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey)) = ARRAY['namespace','vector_id']) AS has_composite";

pub struct VectorPgStore {
    pool: PgPool,
    config: VectorPgConfig,
    extension_installed: AtomicBool,
}

impl VectorPgStore {
    pub fn new(pool: PgPool, config: VectorPgConfig) -> Self {
        Self {
            pool,
            config,
            extension_installed: AtomicBool::new(false),
        }
    }

    pub fn config(&self) -> &VectorPgConfig {
        &self.config
    }

    fn table_name(&self, index_name: &str) -> Result<String, VectorPgError> {
        parse_identifier(index_name, "index name")
    }

    async fn table_exists(&self, table: &str) -> Result<bool, sqlx::Error> {
        let qualified = qualified_table(&self.config.schema, table);
        let row: Option<(Option<i32>,)> = sqlx::query_as("SELECT to_regclass($1)::oid::int4")
            .bind(qualified)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some_and(|(oid,)| oid.is_some()))
    }

    async fn ensure_schema_exists(&self) -> Result<(), VectorPgError> {
        let schema = &self.config.schema;
        let exists: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM information_schema.schemata WHERE catalog_name = current_catalog AND schema_name = $1",
        )
        .bind(schema.clone())
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        if exists.is_some() {
            return Ok(());
        }
        let sql = format!("CREATE SCHEMA IF NOT EXISTS {}", quote_ident(schema));
        if sqlx::query(&sql).execute(&self.pool).await.is_err() {
            return Err(VectorPgError::new(
                500,
                format!("Unable to create schema \"{schema}\". This requires CREATE privilege on the database. Either create the schema manually or grant CREATE privilege to the user."),
            ));
        }
        Ok(())
    }

    async fn ensure_extension(&self) {
        if self.extension_installed.load(Ordering::Relaxed) {
            return;
        }
        let exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM pg_extension WHERE extname = 'vector'")
            .fetch_optional(&self.pool)
            .await
            .unwrap_or(None);
        if exists.is_some() {
            self.extension_installed.store(true, Ordering::Relaxed);
            return;
        }
        let sql = if self.config.schema == "public" {
            "CREATE EXTENSION IF NOT EXISTS vector".to_owned()
        } else {
            format!(
                "CREATE EXTENSION IF NOT EXISTS vector SCHEMA {}",
                quote_ident(&self.config.schema)
            )
        };
        if sqlx::query(&sql).execute(&self.pool).await.is_ok() {
            self.extension_installed.store(true, Ordering::Relaxed);
        }
    }

    async fn ensure_namespace_ready(&self, table: &str) -> Result<(), VectorPgError> {
        let qualified = qualified_table(&self.config.schema, table);
        let mut conn = self.pool.acquire().await.map_err(|error| VectorPgError::new(500, error.to_string()))?;
        let lock_sql = format!(
            "SELECT pg_advisory_xact_lock((1936876916::bigint << 32) | to_regclass('{}')::oid::bigint)",
            qualified.replace('\'', "''")
        );
        let mut tx = conn
            .begin()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        sqlx::query(&lock_sql)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        let state: (bool, bool, bool) = sqlx::query_as(NAMESPACE_STATE_SQL)
            .bind(qualified.clone())
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        let (has_vector_id, has_namespace, has_composite) = state;
        if !has_vector_id {
            tx.rollback().await.ok();
            return Ok(());
        }
        if !has_namespace || !has_composite {
            let alter = format!(
                "ALTER TABLE {} ADD COLUMN IF NOT EXISTS namespace VARCHAR(255) NOT NULL DEFAULT 'default'",
                qualified_table(&self.config.schema, table)
            );
            sqlx::query(&alter)
                .execute(&mut *tx)
                .await
                .map_err(|error| VectorPgError::new(500, error.to_string()))?;
            let stem = if table.len() > 51 { &table[..51] } else { table };
            let namespace_index = format!("{stem}_ns_vec_uidx");
            let create_index = format!(
                "CREATE UNIQUE INDEX IF NOT EXISTS {} ON {} (namespace, vector_id)",
                quote_ident(&namespace_index),
                qualified_table(&self.config.schema, table)
            );
            sqlx::query(&create_index)
                .execute(&mut *tx)
                .await
                .map_err(|error| VectorPgError::new(500, error.to_string()))?;
            let drop_legacy = format!(
                "DO $do$ DECLARE c record; BEGIN FOR c IN SELECT con.conname FROM pg_constraint con WHERE con.conrelid = to_regclass('{tbl}') AND con.contype = 'u' AND (SELECT array_agg(a.attname::text ORDER BY a.attname::text) FROM pg_attribute a WHERE a.attrelid = con.conrelid AND a.attnum = ANY(con.conkey)) = ARRAY['vector_id'] LOOP EXECUTE format('ALTER TABLE {schema} DROP CONSTRAINT %I', c.conname); END LOOP; END $do$;",
                tbl = qualified_table(&self.config.schema, table),
                schema = quote_ident(&self.config.schema),
            );
            let _ = sqlx::query(&drop_legacy).execute(&mut *tx).await;
        }
        let recheck: (bool, bool, bool) = sqlx::query_as(NAMESPACE_STATE_SQL)
            .bind(qualified)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        if !recheck.2 {
            tx.rollback().await.ok();
            return Err(VectorPgError::new(
                500,
                format!("Vector index \"{}\" requires a valid unique (namespace, vector_id) index. Resolve conflicting index names and retry the namespace migration.", table),
            ));
        }
        tx.commit()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        Ok(())
    }

    async fn ensure_search_path(&self, conn: &mut PgConnection) -> Result<(), VectorPgError> {
        let schema: Option<String> = sqlx::query_scalar(
            "SELECT n.nspname FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace WHERE e.extname = 'vector' LIMIT 1",
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        let Some(ext_schema) = schema.filter(|schema| schema != "public" && schema != "pg_catalog") else {
            return Ok(());
        };
        let mut parts: Vec<String> = vec![quote_ident(&ext_schema)];
        if self.config.schema != ext_schema {
            parts.push(quote_ident(&self.config.schema));
        }
        parts.push(quote_ident("public"));
        let sql = format!("SET search_path TO {}", parts.join(", "));
        sqlx::query(&sql)
            .execute(&mut *conn)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        Ok(())
    }

    async fn embedding_dim(&self, conn: &mut PgConnection, table: &str) -> Result<Option<i32>, VectorPgError> {
        let qualified = qualified_table(&self.config.schema, table);
        let row: Option<(i32,)> = sqlx::query_as(EMBEDDING_DIM_SQL)
            .bind(qualified)
            .fetch_optional(&mut *conn)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        Ok(row.map(|(dim,)| dim))
    }

    async fn index_config(
        &self,
        conn: &mut PgConnection,
        table: &str,
    ) -> Result<Option<(String, Option<String>)>, VectorPgError> {
        let qualified = qualified_table(&self.config.schema, table);
        let index_name = format!("{table}_vector_idx");
        let row: Option<(String, Option<String>)> = sqlx::query_as(INDEX_CONFIG_SQL)
            .bind(qualified)
            .bind(index_name)
            .fetch_optional(&mut *conn)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        Ok(row)
    }

    async fn count_rows(&self, conn: &mut PgConnection, table: &str) -> Result<i64, VectorPgError> {
        let qualified = qualified_table(&self.config.schema, table);
        let sql = format!("SELECT COUNT(*)::bigint AS total FROM {}", qualified);
        let row: (i64,) = sqlx::query_as(&sql)
            .fetch_one(&mut *conn)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        Ok(row.0)
    }

    async fn require_table(&self, table: &str) -> Result<(), VectorPgError> {
        if !self.table_exists(table).await.map_err(|error| VectorPgError::new(500, error.to_string()))? {
            return Err(VectorPgError::new(
                500,
                format!(
                    "Vector table \"{}\".\"{}\" does not exist",
                    self.config.schema, table
                ),
            ));
        }
        Ok(())
    }

    pub async fn create_index(&self, body: &Value) -> Result<Value, VectorPgError> {
        let index_name = body["indexName"]
            .as_str()
            .ok_or_else(|| VectorPgError::new(500, "Invalid index name: . Must start with a letter or underscore, contain only letters, numbers, or underscores, and be at most 63 characters long."))?;
        let table = self.table_name(index_name)?;
        let dimension = body["dimension"].as_f64().ok_or_else(|| {
            VectorPgError::new(500, "Dimension must be a positive integer")
        })?;
        if dimension.fract() != 0.0 || dimension <= 0.0 {
            return Err(VectorPgError::new(500, "Dimension must be a positive integer"));
        }
        let dimension = dimension as i64;
        if dimension > self.config.max_dimension {
            return Err(VectorPgError::new(
                500,
                format!(
                    "Vector dimension {dimension} exceeds configured maximum {}.",
                    self.config.max_dimension
                ),
            ));
        }
        let metric = body["metric"].as_str().unwrap_or("cosine");
        let metric = if ["cosine", "euclidean", "dotproduct"].contains(&metric) {
            metric
        } else {
            "cosine"
        };
        self.ensure_schema_exists().await?;
        self.ensure_extension().await;
        let create_table = format!(
            "CREATE TABLE IF NOT EXISTS {} (id SERIAL PRIMARY KEY, vector_id TEXT NOT NULL, embedding vector({dimension}), metadata JSONB DEFAULT '{{}}'::jsonb, namespace VARCHAR(255) NOT NULL DEFAULT 'default')",
            qualified_table(&self.config.schema, &table)
        );
        sqlx::query(&create_table)
            .execute(&self.pool)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        self.ensure_namespace_ready(&table).await?;
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        self.ensure_search_path(&mut conn).await?;
        let existing = self.index_config(&mut conn, &table).await?;
        let expected_opclass = opclass_for_metric(metric);
        let matches = existing.as_ref().is_some_and(|(index_type, opclass)| {
            index_type == "ivfflat" && opclass.as_deref() == Some(expected_opclass)
        });
        if !matches {
            if existing.is_some() {
                let drop_sql = format!(
                    "DROP INDEX IF EXISTS {}",
                    quote_ident(&format!("{table}_vector_idx"))
                );
                sqlx::query(&drop_sql)
                    .execute(&self.pool)
                    .await
                    .map_err(|error| VectorPgError::new(500, error.to_string()))?;
            }
            let count = self.count_rows(&mut conn, &table).await?;
            let lists = (100.0_f64)
                .max((4000.0_f64).min(((count as f64).sqrt() * 2.0).floor())) as i64;
            let create_index_sql = format!(
                "CREATE INDEX IF NOT EXISTS {} ON {} USING ivfflat (embedding {}) WITH (lists={})",
                quote_ident(&format!("{table}_vector_idx")),
                qualified_table(&self.config.schema, &table),
                expected_opclass,
                lists
            );
            sqlx::query(&create_index_sql)
                .execute(&self.pool)
                .await
                .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        }
        Ok(json!({"success": true}))
    }

    pub async fn upsert(&self, body: &Value) -> Result<Value, VectorPgError> {
        let index_name = body["indexName"].as_str().unwrap_or_default();
        let table = self.table_name(index_name)?;
        let vectors_value = body["vectors"].as_array().ok_or_else(|| {
            VectorPgError::new(500, "Unknown error")
        })?;
        if vectors_value.is_empty() {
            return Err(VectorPgError::new(500, "Unknown error"));
        }
        let mut vectors: Vec<Vec<f64>> = Vec::with_capacity(vectors_value.len());
        for vector in vectors_value {
            let Some(array) = vector.as_array() else {
                return Err(VectorPgError::new(500, "Unknown error"));
            };
            let mut row = Vec::with_capacity(array.len());
            for value in array {
                let Some(number) = value.as_f64() else {
                    return Err(VectorPgError::new(500, "Unknown error"));
                };
                if !number.is_finite() {
                    return Err(VectorPgError::new(500, "Unknown error"));
                }
                row.push(number);
            }
            if row.is_empty() {
                return Err(VectorPgError::new(500, "Unknown error"));
            }
            if row.len() as i64 > self.config.max_dimension {
                return Err(VectorPgError::new(
                    500,
                    format!(
                        "Vector dimension {} exceeds configured maximum {} for index {}.",
                        row.len(),
                        self.config.max_dimension,
                        index_name
                    ),
                ));
            }
            vectors.push(row);
        }
        let metadata_value = body["metadata"].as_array();
        let metadata: Vec<Value> = match metadata_value {
            Some(array) => {
                if array.len() != vectors.len() {
                    return Err(VectorPgError::new(500, "Unknown error"));
                }
                array.clone()
            }
            None => vec![json!({}); vectors.len()],
        };
        for (index, item) in metadata.iter().enumerate() {
            if !item.is_object() {
                return Err(VectorPgError::new(500, "Unknown error"));
            }
            let serialized = item.to_string();
            if serialized.len() > self.config.max_metadata_bytes {
                return Err(VectorPgError::new(
                    500,
                    format!(
                        "Metadata payload for index {} at position {} exceeds configured maximum {} bytes.",
                        index_name,
                        index,
                        self.config.max_metadata_bytes
                    ),
                ));
            }
        }
        let ids: Vec<String> = match body["ids"].as_array() {
            Some(array) => {
                if array.len() != vectors.len() {
                    return Err(VectorPgError::new(500, "Unknown error"));
                }
                let mut parsed = Vec::with_capacity(array.len());
                for value in array {
                    let Some(text) = value.as_str() else {
                        return Err(VectorPgError::new(500, "Unknown error"));
                    };
                    parsed.push(text.to_owned());
                }
                parsed
            }
            None => (0..vectors.len())
                .map(|_| uuid::Uuid::new_v4().to_string())
                .collect(),
        };
        self.require_table(&table).await?;
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        let dim = self
            .embedding_dim(&mut conn, &table)
            .await?
            .ok_or_else(|| {
                VectorPgError::new(
                    500,
                    format!(
                        "Vector table \"{}\".\"{}\" does not exist",
                        self.config.schema, table
                    ),
                )
            })?;
        let dim = dim as usize;
        for vector in &vectors {
            if vector.len() != dim {
                return Err(VectorPgError::new(
                    500,
                    format!(
                        "Vector dimension mismatch: Index \"{}\" expects {} dimensions but got {} dimensions. Either use a matching embedding model or delete and recreate the index with the new dimension.",
                        index_name, dim, vector.len()
                    ),
                ));
            }
        }
        self.ensure_namespace_ready(&table).await?;
        self.ensure_search_path(&mut conn).await?;
        let count = self.count_rows(&mut conn, &table).await?;
        if count + vectors.len() as i64 > self.config.max_rows {
            return Err(VectorPgError::new(
                500,
                format!(
                    "Upsert into index {} would exceed configured row maximum {}.",
                    index_name, self.config.max_rows
                ),
            ));
        }
        let duplicates: Vec<usize> = {
            let mut seen = std::collections::HashMap::new();
            let mut duplicates = Vec::new();
            for (index, id) in ids.iter().enumerate() {
                if seen.insert(id.clone(), index).is_some() {
                    duplicates.push(index);
                }
            }
            duplicates
        };
        let table_sql = qualified_table(&self.config.schema, &table);
        let namespace = &self.config.namespace;
        let mut tx = conn
            .begin()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        let result = if duplicates.is_empty() {
            self.insert_chunked(&mut tx, &table_sql, index_name, &ids, &vectors, &metadata, namespace)
                .await
        } else {
            let mut result = Ok(());
            for index in 0..vectors.len() {
                if let Err(error) = self
                    .insert_row(&mut tx, &table_sql, index_name, &ids[index], &vectors[index], &metadata[index], namespace)
                    .await
                {
                    result = Err(error);
                    break;
                }
            }
            result
        };
        match result {
            Ok(()) => tx
                .commit()
                .await
                .map_err(|error| VectorPgError::new(500, error.to_string()))?,
            Err(error) => {
                tx.rollback().await.ok();
                return Err(error);
            }
        }
        Ok(json!({"ids": ids}))
    }

    async fn insert_row(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        table_sql: &str,
        index_name: &str,
        vector_id: &str,
        vector: &[f64],
        metadata: &Value,
        namespace: &str,
    ) -> Result<(), VectorPgError> {
        let sql = format!(
            "INSERT INTO {table_sql} (vector_id, embedding, metadata, namespace) VALUES ($1, $2::vector, $3::jsonb, $4) ON CONFLICT (namespace, vector_id) DO UPDATE SET embedding = EXCLUDED.embedding, metadata = EXCLUDED.metadata"
        );
        sqlx::query(&sql)
            .bind(vector_id)
            .bind(format_vector_literal(vector))
            .bind(metadata_json(metadata))
            .bind(namespace)
            .execute(&mut **tx)
            .await
            .map_err(|error| map_pg_error(error, index_name))?;
        Ok(())
    }

    async fn insert_chunked(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        table_sql: &str,
        index_name: &str,
        ids: &[String],
        vectors: &[Vec<f64>],
        metadata: &[Value],
        namespace: &str,
    ) -> Result<(), VectorPgError> {
        const CHUNK: usize = 16_383;
        for (chunk_index, chunk) in ids.chunks(CHUNK).enumerate() {
            let base = chunk_index * CHUNK;
            let mut tuples = Vec::with_capacity(chunk.len());
            let mut param_index = 1usize;
            for offset in 0..chunk.len() {
                tuples.push(format!(
                    "(${p}, ${vector}::vector, ${meta}::jsonb, ${ns})",
                    p = param_index,
                    vector = param_index + 1,
                    meta = param_index + 2,
                    ns = param_index + 3,
                ));
                param_index += 4;
                let _ = base + offset;
            }
            let sql = format!(
                "INSERT INTO {table_sql} (vector_id, embedding, metadata, namespace) VALUES {} ON CONFLICT (namespace, vector_id) DO UPDATE SET embedding = EXCLUDED.embedding, metadata = EXCLUDED.metadata",
                tuples.join(", ")
            );
            let mut query = sqlx::query(&sql);
            for offset in 0..chunk.len() {
                let row = base + offset;
                query = query
                    .bind(ids[row].clone())
                    .bind(format_vector_literal(&vectors[row]))
                    .bind(metadata_json(&metadata[row]))
                    .bind(namespace);
            }
            query
                .execute(&mut **tx)
                .await
                .map_err(|error| map_pg_error(error, index_name))?;
        }
        Ok(())
    }

    pub async fn query(&self, body: &Value) -> Result<Value, VectorPgError> {
        let index_name = body["indexName"].as_str().unwrap_or_default();
        let table = self.table_name(index_name)?;
        let top_k: i64 = match body["topK"].as_i64() {
            Some(top_k) => {
                if top_k <= 0 {
                    return Err(VectorPgError::new(500, "Unknown error"));
                }
                top_k
            }
            None => 10,
        };
        if top_k > self.config.max_top_k {
            return Err(VectorPgError::new(
                500,
                format!(
                    "Query topK {top_k} exceeds configured maximum {}.",
                    self.config.max_top_k
                ),
            ));
        }
        let query_vector_value = body["queryVector"].as_array().ok_or_else(|| {
            VectorPgError::new(500, "Invalid query vector: every entry must be a finite number.")
        })?;
        let mut query_vector: Vec<f64> = Vec::with_capacity(query_vector_value.len());
        for value in query_vector_value {
            let Some(number) = value.as_f64() else {
                return Err(VectorPgError::new(
                    500,
                    "Invalid query vector: every entry must be a finite number.",
                ));
            };
            if !number.is_finite() {
                return Err(VectorPgError::new(
                    500,
                    "Invalid query vector: every entry must be a finite number.",
                ));
            }
            query_vector.push(number);
        }
        if query_vector.is_empty() {
            return Err(VectorPgError::new(
                500,
                "Invalid query vector: every entry must be a finite number.",
            ));
        }
        self.require_table(&table).await?;
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        self.ensure_search_path(&mut conn).await?;
        let dim = self
            .embedding_dim(&mut conn, &table)
            .await?
            .ok_or_else(|| {
                VectorPgError::new(
                    500,
                    format!(
                        "Vector table \"{}\".\"{}\" does not exist",
                        self.config.schema, table
                    ),
                )
            })? as usize;
        if query_vector.len() != dim {
            return Err(VectorPgError::new(
                500,
                format!("expected {dim} dimensions, not {}", query_vector.len()),
            ));
        }
        let config = self.index_config(&mut conn, &table).await?;
        let metric = metric_for_opclass(config.as_ref().and_then(|(_, opclass)| opclass.as_deref()));
        let score_expr = match metric {
            "euclidean" => format!(
                "1.0 / (1.0 + (embedding <-> '{}'::vector))",
                format_vector_literal(&query_vector)
            ),
            "dotproduct" => format!(
                "(embedding <#> '{}'::vector) * -1",
                format_vector_literal(&query_vector)
            ),
            _ => format!(
                "1 - (embedding <=> '{}'::vector)",
                format_vector_literal(&query_vector)
            ),
        };
        let filter_value = body.get("filter").cloned().unwrap_or(Value::Null);
        let translated = translate_filter(&filter_value)?;
        let mut plan = build_filter_query(&translated, -1.0, top_k)?;
        let table_sql = qualified_table(&self.config.schema, &table);
        let include_vector = body["includeVector"].as_bool().unwrap_or(false);
        let namespace_param = plan.values.len() + 1;
        let where_sql = if plan.sql.is_empty() {
            format!("WHERE namespace = ${namespace_param}")
        } else {
            let filter_clause = plan.sql.trim_start_matches("WHERE ").to_owned();
            format!("WHERE namespace = ${namespace_param} AND ({filter_clause})")
        };
        let select_columns = if include_vector {
            "vector_id AS id, {score} AS score, metadata::text AS metadata, embedding::text AS embedding"
        } else {
            "vector_id AS id, {score} AS score, metadata::text AS metadata"
        };
        let sql = format!(
            "WITH vector_scores AS (SELECT {} FROM {table_sql} {where_sql}) SELECT * FROM vector_scores WHERE score > $1 ORDER BY score DESC LIMIT $2",
            select_columns.replace("{score}", &score_expr)
        );
        let mut final_values: Vec<FilterBind> = plan.values.split_off(2);
        final_values.push(FilterBind::Text(self.config.namespace.clone()));
        let mut query = sqlx::query(&sql).bind(-1.0_f64).bind(top_k);
        for bound in &final_values {
            match bound {
                FilterBind::Text(text) => query = query.bind(text.clone()),
                FilterBind::Number(number) => query = query.bind(number),
                FilterBind::Json(text) => query = query.bind(text.clone()),
                FilterBind::TextArray(values) => query = query.bind(values.clone()),
                FilterBind::JsonArray(values) => query = query.bind(values.clone()),
            }
        }
        let rows = query
            .fetch_all(&mut *conn)
            .await
            .map_err(|error| map_pg_query_error(error))?;
        let mut results = Vec::with_capacity(rows.len());
        for row in rows {
            let id: String = row.try_get("id").map_err(|error| VectorPgError::new(500, error.to_string()))?;
            let score: f64 = row.try_get("score").map_err(|error| VectorPgError::new(500, error.to_string()))?;
            let metadata_text: String = row.try_get("metadata").map_err(|error| VectorPgError::new(500, error.to_string()))?;
            let metadata: Value = serde_json::from_str(&metadata_text)
                .map_err(|error| VectorPgError::new(500, error.to_string()))?;
            let mut item = serde_json::Map::new();
            item.insert("id".to_owned(), json!(id));
            item.insert("score".to_owned(), json!(score));
            item.insert("metadata".to_owned(), metadata);
            if include_vector {
                let embedding_text: String = row.try_get("embedding").map_err(|error| VectorPgError::new(500, error.to_string()))?;
                let vector: Value = serde_json::from_str(&embedding_text)
                    .map_err(|error| VectorPgError::new(500, error.to_string()))?;
                item.insert("vector".to_owned(), vector);
            }
            results.push(Value::Object(item));
        }
        Ok(Value::Array(results))
    }

    pub async fn describe_index(&self, index_name: &str) -> Result<Value, VectorPgError> {
        let table = self.table_name(index_name)?;
        self.require_table(&table).await?;
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        self.ensure_search_path(&mut conn).await?;
        let dim = self.embedding_dim(&mut conn, &table).await?;
        let config = self.index_config(&mut conn, &table).await?;
        let metric = metric_for_opclass(config.as_ref().and_then(|(_, opclass)| opclass.as_deref()));
        let count = self.count_rows(&mut conn, &table).await?;
        Ok(json!({
            "dimension": dim,
            "count": count,
            "metric": metric.to_lowercase(),
        }))
    }

    pub async fn list_indexes(&self) -> Result<Value, VectorPgError> {
        let sql = "SELECT table_name FROM information_schema.tables WHERE table_schema = $1 AND EXISTS(SELECT 1 FROM information_schema.columns c WHERE c.table_schema = information_schema.tables.table_schema AND c.table_name = information_schema.tables.table_name AND c.column_name = 'vector_id' AND c.data_type = 'text') AND EXISTS(SELECT 1 FROM information_schema.columns c WHERE c.table_schema = information_schema.tables.table_schema AND c.table_name = information_schema.tables.table_name AND c.column_name = 'embedding' AND c.udt_name IN ('vector','halfvec','bit','sparsevec')) AND EXISTS(SELECT 1 FROM information_schema.columns c WHERE c.table_schema = information_schema.tables.table_schema AND c.table_name = information_schema.tables.table_name AND c.column_name = 'metadata' AND c.data_type = 'jsonb') ORDER BY table_name";
        let rows: Vec<(String,)> = sqlx::query_as(sql)
            .bind(self.config.schema.clone())
            .fetch_all(&self.pool)
            .await
            .map_err(|error| VectorPgError::new(500, error.to_string()))?;
        Ok(Value::Array(
            rows.into_iter().map(|(name,)| json!(name)).collect(),
        ))
    }

    pub fn list_vectors(&self) -> Value {
        json!({"vectors": [json!({
            "name": self.config.store_name,
            "id": self.config.store_name,
            "type": "PgVector",
        })]})
    }
}

fn metadata_json(metadata: &Value) -> String {
    if metadata.is_object() {
        metadata.to_string()
    } else {
        json!({}).to_string()
    }
}

fn map_pg_error(error: sqlx::Error, index_name: &str) -> VectorPgError {
    let message = match &error {
        sqlx::Error::Database(database) => database.message().to_owned(),
        other => other.to_string(),
    };
    if message.contains("expected") && message.contains("dimensions") {
        if let Some((expected, actual)) = parse_dimension_mismatch(&message) {
            return VectorPgError::new(
                500,
                format!(
                    "Vector dimension mismatch: Index \"{index_name}\" expects {expected} dimensions but got {actual} dimensions. Either use a matching embedding model or delete and recreate the index with the new dimension."
                ),
            );
        }
    }
    VectorPgError::new(500, message)
}

fn map_pg_query_error(error: sqlx::Error) -> VectorPgError {
    let message = match &error {
        sqlx::Error::Database(database) => database.message().to_owned(),
        other => other.to_string(),
    };
    if message.contains("expected") && message.contains("dimensions") {
        if let Some((expected, actual)) = parse_dimension_mismatch(&message) {
            return VectorPgError::new(500, format!("expected {expected} dimensions, not {actual}"));
        }
    }
    VectorPgError::new(500, message)
}

fn parse_dimension_mismatch(message: &str) -> Option<(usize, usize)> {
    let expected_start = message.find("expected ")? + "expected ".len();
    let rest = &message[expected_start..];
    let expected_end = rest.find(" dimensions, not ")?;
    let expected: usize = rest[..expected_end].trim().parse().ok()?;
    let actual_start = expected_end + " dimensions, not ".len();
    let actual_rest = &rest[actual_start..];
    let actual_end = actual_rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(actual_rest.len());
    let actual: usize = actual_rest[..actual_end].trim().parse().ok()?;
    Some((expected, actual))
}

