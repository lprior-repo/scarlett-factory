use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool, Postgres, Transaction, pool::PoolConnection};

#[path = "vector-pg-search.rs"]
mod search;
use search::MAX_RESULT_BYTES;

#[path = "vector-pg-upsert.rs"]
mod upsert;

const DATABASE_BUDGET: Duration = Duration::from_secs(8);
const MAX_ID_BYTES: usize = 1024;
const INDEX_PREFIX: &str = "_scarlett_vec_";
const TABLE_MARKER: &str = "scarlett:vector-index:v1";
const RETIRED_LOCAL_INDEX_PREFIX: &str = "scarlett:vector-index:v2:local;";
const PROJECT_TABLE_PREFIX: &str = "scarlett:vector-index:v3:project;";

#[derive(Clone, Debug)]
pub struct VectorPgError {
    pub status: u16,
    pub message: String,
}

impl VectorPgError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl From<sqlx::Error> for VectorPgError {
    fn from(error: sqlx::Error) -> Self {
        let code = error.as_database_error().and_then(|db| db.code());
        match code.as_deref() {
            Some("57014" | "55P03" | "25P03" | "25P04") => {
                Self::new(504, "Vector database deadline exceeded")
            }
            _ => {
                tracing::warn!(%error, "Vector database operation failed");
                Self::new(500, "Vector database operation failed")
            }
        }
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
    pub max_metadata_bytes: i64,
}

impl VectorPgConfig {
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, VectorPgError> {
        let read = |name: &str| var(name).filter(|value| !value.is_empty());
        let Some(store_name) = read("SCARLETT_VECTOR_STORE_NAME") else {
            return Ok(None);
        };
        let schema = read("SCARLETT_VECTOR_SCHEMA").ok_or_else(|| {
            VectorPgError::new(500, "SCARLETT_VECTOR_SCHEMA must name a dedicated schema for the named vector store; legacy schemas are not adopted")
        })?;
        let config = Self {
            store_name,
            namespace: read("SCARLETT_VECTOR_NAMESPACE").unwrap_or_else(|| "default".to_owned()),
            schema,
            max_dimension: cap(&read, "SCARLETT_VECTOR_MAX_DIMENSION", 2000)?,
            max_rows: cap(&read, "SCARLETT_VECTOR_MAX_ROWS", 1_000_000)?,
            max_top_k: cap(&read, "SCARLETT_VECTOR_MAX_TOP_K", 1000)?,
            max_metadata_bytes: cap(&read, "SCARLETT_VECTOR_MAX_METADATA_BYTES", 65_536)?,
        };
        config.validate()?;
        Ok(Some(config))
    }

    fn validate(&self) -> Result<(), VectorPgError> {
        if self.store_name.is_empty()
            || self.store_name.len() > 63
            || !self
                .store_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(VectorPgError::new(500, "Invalid HTTP vector store name"));
        }
        let schema = self.schema.to_ascii_lowercase();
        if !is_identifier(&self.schema)
            || matches!(schema.as_str(), "public" | "information_schema")
            || schema.starts_with("pg_")
        {
            return Err(VectorPgError::new(
                500,
                "Vector storage requires a dedicated non-public schema; legacy schemas are not adopted",
            ));
        }
        if self.namespace.is_empty()
            || self.namespace.len() > 255
            || self.namespace.chars().any(char::is_control)
        {
            return Err(VectorPgError::new(500, "Invalid vector namespace"));
        }
        if !(1..=2000).contains(&self.max_dimension)
            || self.max_rows < 1
            || !(1..=1000).contains(&self.max_top_k)
            || !(1..=MAX_RESULT_BYTES as i64).contains(&self.max_metadata_bytes)
        {
            return Err(VectorPgError::new(
                500,
                "Invalid vector limits: dimension 1–2000, topK 1–1000, metadata 1–2097152 bytes, rows positive",
            ));
        }
        Ok(())
    }
}

fn cap(
    read: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: i64,
) -> Result<i64, VectorPgError> {
    match read(name) {
        Some(raw) => raw.trim().parse().map_err(|_| {
            VectorPgError::new(
                500,
                format!("Environment variable {name} must be a positive integer"),
            )
        }),
        None => Ok(default),
    }
}

fn is_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 63
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

struct IndexName<'a> {
    logical: &'a str,
    relation: String,
    table: String,
    primary: String,
    metric_index: String,
}

impl<'a> IndexName<'a> {
    fn new(
        schema: &str,
        logical: &'a str,
        project: Option<uuid::Uuid>,
    ) -> Result<Self, VectorPgError> {
        if !is_identifier(logical) || logical.starts_with(INDEX_PREFIX) {
            return Err(VectorPgError::new(
                400,
                "Invalid vector index name or reserved prefix",
            ));
        }
        let identity = project.map_or_else(
            || logical.to_owned(),
            |project| format!("{project}\0{logical}"),
        );
        let digest = format!("{:x}", Sha256::digest(identity.as_bytes()));
        let relation = project.map_or_else(
            || logical.to_owned(),
            |_| format!("{INDEX_PREFIX}{}", &digest[..40]),
        );
        let stem = format!("{INDEX_PREFIX}{}", &digest[..40]);
        Ok(Self {
            logical,
            table: qualified(schema, &relation),
            relation,
            primary: format!("{stem}_pk"),
            metric_index: format!("{stem}_ivf"),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Metric {
    Cosine,
    Euclidean,
    DotProduct,
}

impl Metric {
    fn config(value: &Value) -> Self {
        match value.as_str() {
            Some("euclidean") => Self::Euclidean,
            Some("dotproduct") => Self::DotProduct,
            _ => Self::Cosine,
        }
    }

    fn from_opclass(name: &str) -> Result<Self, VectorPgError> {
        match name {
            "vector_cosine_ops" => Ok(Self::Cosine),
            "vector_l2_ops" => Ok(Self::Euclidean),
            "vector_ip_ops" => Ok(Self::DotProduct),
            _ => Err(unowned_index()),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cosine => "cosine",
            Self::Euclidean => "euclidean",
            Self::DotProduct => "dotproduct",
        }
    }

    fn opclass(self) -> &'static str {
        match self {
            Self::Cosine => "vector_cosine_ops",
            Self::Euclidean => "vector_l2_ops",
            Self::DotProduct => "vector_ip_ops",
        }
    }

}

async fn within_budget<T>(
    operation: impl Future<Output = Result<T, VectorPgError>>,
) -> Result<T, VectorPgError> {
    tokio::time::timeout(DATABASE_BUDGET, operation)
        .await
        .map_err(|_| VectorPgError::new(504, "Vector database operation deadline exceeded"))?
}

struct Checkout {
    conn: PoolConnection<Postgres>,
    committed: bool,
}

impl Checkout {
    async fn start(pool: &PgPool) -> Result<Self, VectorPgError> {
        let conn = tokio::time::timeout(Duration::from_secs(2), pool.acquire())
            .await
            .map_err(|_| VectorPgError::new(504, "Vector database checkout deadline exceeded"))??;
        Ok(Self {
            conn,
            committed: false,
        })
    }

    async fn begin(&mut self) -> Result<Transaction<'_, Postgres>, VectorPgError> {
        let mut tx = self
            .conn
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        sqlx::query(
            "SELECT pg_catalog.set_config('statement_timeout', '2500ms', true),
                    pg_catalog.set_config('lock_timeout', '1000ms', true),
                    pg_catalog.set_config('idle_in_transaction_session_timeout', '5000ms', true),
                    pg_catalog.set_config('search_path', 'pg_catalog, pg_temp', true),
                    CASE WHEN pg_catalog.current_setting('transaction_timeout', true) IS NOT NULL
                         THEN pg_catalog.set_config('transaction_timeout', '7000ms', true) END",
        )
        .execute(&mut *tx)
        .await?;
        Ok(tx)
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if !self.committed {
            self.conn.close_on_drop();
        }
    }
}

const EXTENSION_SQL: &str = "
SELECT n.nspname
FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace
JOIN pg_type v ON v.typnamespace = n.oid AND v.typname = 'vector' AND v.typtype = 'b'
JOIN pg_am am ON am.amname = 'ivfflat' AND am.amtype = 'i'
WHERE e.extname = 'vector' AND has_schema_privilege(n.oid, 'USAGE') AND has_type_privilege(v.oid, 'USAGE')
  AND 8 = (
    SELECT count(*) FROM pg_depend d
    WHERE d.refclassid = 'pg_extension'::regclass AND d.refobjid = e.oid AND d.deptype = 'e'
      AND ((d.classid = 'pg_type'::regclass AND d.objid = v.oid)
        OR (d.classid = 'pg_am'::regclass AND d.objid = am.oid)
        OR (d.classid = 'pg_opclass'::regclass AND d.objid IN (
          SELECT oid FROM pg_opclass WHERE opcnamespace = n.oid AND opcmethod = am.oid
            AND opcintype = v.oid AND opcname IN ('vector_cosine_ops','vector_l2_ops','vector_ip_ops')))
        OR (d.classid = 'pg_operator'::regclass AND d.objid IN (
          SELECT oid FROM pg_operator WHERE oprnamespace = n.oid AND oprleft = v.oid
            AND oprright = v.oid AND oprname IN ('<=>','<->','<#>'))))
  )";

async fn verify_extension(conn: &mut PgConnection) -> Result<String, VectorPgError> {
    let unavailable = || {
        VectorPgError::new(
            503,
            "Install pgvector with the vector type, distance operators and ivfflat operator classes before enabling the vector store",
        )
    };
    let extension: String = sqlx::query_scalar(EXTENSION_SQL)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(unavailable)?;
    let ty = qualified(&extension, "vector");
    let schema = quote_ident(&extension);
    let probe = format!(
        "SELECT ('[1]'::{ty} OPERATOR({schema}.<=>) '[1]'::{ty}) = 0
                         AND ('[1]'::{ty} OPERATOR({schema}.<->) '[1]'::{ty}) = 0
                         AND ('[1]'::{ty} OPERATOR({schema}.<#>) '[1]'::{ty}) = -1"
    );
    if !sqlx::query_scalar::<_, bool>(&probe)
        .fetch_one(conn)
        .await?
    {
        return Err(unavailable());
    }
    Ok(extension)
}

const SCHEMA_SQL: &str = "
SELECT COALESCE(n.nspowner = (SELECT oid FROM pg_roles WHERE rolname = current_user)
       AND obj_description(n.oid, 'pg_namespace') = $2
       AND NOT EXISTS (SELECT 1 FROM pg_extension WHERE extnamespace = n.oid)
       AND NOT EXISTS (
           SELECT 1 FROM aclexplode(COALESCE(n.nspacl, acldefault('n', n.nspowner))) acl
           WHERE acl.grantee <> n.nspowner AND acl.privilege_type = 'CREATE'), false)
FROM pg_namespace n WHERE n.nspname = $1";

const TABLE_SQL: &str = "
SELECT c.oid::bigint, COALESCE(c.relkind = 'r' AND c.relowner = n.nspowner, false),
       obj_description(c.oid, 'pg_class')
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.oid = to_regclass($1)";

const INDEX_SQL: &str = "
SELECT a.atttypmod, op.opcname
FROM pg_class t
JOIN pg_attribute a ON a.attrelid = t.oid AND a.attname = 'embedding' AND a.attnum > 0 AND NOT a.attisdropped
JOIN pg_type v ON v.oid = a.atttypid AND v.typname = 'vector'
JOIN pg_namespace n ON n.oid = v.typnamespace AND n.nspname = $3
JOIN pg_class c ON c.relnamespace = t.relnamespace AND c.relname = $2
JOIN pg_am am ON am.oid = c.relam AND am.amname = 'ivfflat'
JOIN pg_index i ON i.indexrelid = c.oid AND i.indrelid = t.oid
JOIN pg_opclass op ON op.oid = i.indclass[0] AND op.opcnamespace = n.oid
WHERE t.oid::bigint = $1 AND a.atttypmod > 0 AND i.indisvalid AND i.indisready
  AND i.indnatts = 1 AND i.indkey[0] = a.attnum AND i.indpred IS NULL
  AND EXISTS (
    SELECT 1 FROM pg_index pk JOIN pg_class p ON p.oid = pk.indexrelid
    JOIN pg_attribute ns ON ns.attrelid = t.oid AND ns.attname = 'namespace' AND NOT ns.attisdropped
    JOIN pg_attribute id ON id.attrelid = t.oid AND id.attname = 'vector_id' AND NOT id.attisdropped
    WHERE pk.indrelid = t.oid AND p.relnamespace = t.relnamespace AND p.relname = $4
      AND pk.indisprimary AND pk.indimmediate AND pk.indisvalid AND pk.indisready AND pk.indpred IS NULL
      AND pk.indnatts = 2 AND pk.indkey[0] = ns.attnum AND pk.indkey[1] = id.attnum)
  AND NOT EXISTS (
    SELECT 1 FROM pg_index legacy JOIN pg_attribute id ON id.attrelid = t.oid
        AND id.attname = 'vector_id' AND NOT id.attisdropped
    WHERE legacy.indrelid = t.oid AND legacy.indisunique
      AND legacy.indnkeyatts = 1 AND legacy.indkey[0] = id.attnum)";

fn unowned_schema() -> VectorPgError {
    VectorPgError::new(
        409,
        "Vector schema is not owned by this store; use a new dedicated schema. Legacy schema adoption and migration are not supported",
    )
}

fn unowned_index() -> VectorPgError {
    VectorPgError::new(
        409,
        "Index is not an intact store-owned vector index. Legacy index adoption and migration are not supported",
    )
}

pub struct VectorPgStore {
    pool: PgPool,
    config: VectorPgConfig,
    extension: String,
    schema_marker: String,
    http_projects: bool,
    project_id: Option<uuid::Uuid>,
}

impl VectorPgStore {
    #[cfg(test)]
    pub async fn open(pool: PgPool, config: VectorPgConfig) -> Result<Self, VectorPgError> {
        Self::open_inner(pool, config, false).await
    }

    pub async fn open_http(pool: PgPool, config: VectorPgConfig) -> Result<Self, VectorPgError> {
        Self::open_inner(pool, config, true).await
    }

    async fn open_inner(
        pool: PgPool,
        config: VectorPgConfig,
        http_projects: bool,
    ) -> Result<Self, VectorPgError> {
        config.validate()?;
        within_budget(async {
            let mut conn = Checkout::start(&pool).await?;
            let mut tx = conn.begin().await?;
            let extension = verify_extension(&mut tx).await?;
            let schema_marker = format!("scarlett:vector-store:v1:{}", config.store_name);
            let store = Self {
                pool,
                config,
                extension,
                schema_marker,
                http_projects,
                project_id: None,
            };
            store.admit_schema(&mut tx).await?;
            if http_projects {
                store.refuse_legacy_rows(&mut tx).await?;
            }
            tx.commit().await?;
            conn.committed = true;
            Ok(store)
        })
        .await
    }

    pub fn config(&self) -> &VectorPgConfig {
        &self.config
    }

    pub fn project(&self, project_id: uuid::Uuid) -> Result<Self, VectorPgError> {
        let mut config = self.config.clone();
        config.namespace = format!("{}/{project_id}", self.config.namespace);
        if config.namespace.len() > 255 {
            return Err(VectorPgError::new(
                500,
                "Vector namespace exceeds 255 bytes after adding the project id",
            ));
        }
        Ok(Self {
            pool: self.pool.clone(),
            config,
            extension: self.extension.clone(),
            schema_marker: self.schema_marker.clone(),
            http_projects: self.http_projects,
            project_id: self.http_projects.then_some(project_id),
        })
    }

    fn index_name<'a>(&self, logical: &'a str) -> Result<IndexName<'a>, VectorPgError> {
        IndexName::new(&self.config.schema, logical, self.project_id)
    }

    fn table_marker(&self, name: &IndexName<'_>) -> String {
        match self.project_id {
            Some(project) => format!("{PROJECT_TABLE_PREFIX}{project};{}", name.logical),
            None => TABLE_MARKER.to_owned(),
        }
    }

    fn owns_table(&self, name: &IndexName<'_>, comment: &str) -> bool {
        match self.project_id {
            Some(_) => comment == self.table_marker(name),
            None => comment == TABLE_MARKER,
        }
    }

    async fn refuse_legacy_rows(&self, conn: &mut PgConnection) -> Result<(), VectorPgError> {
        let relations: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1 AND c.relkind = 'r'
               AND (obj_description(c.oid, 'pg_class') = $2 OR
                    left(obj_description(c.oid, 'pg_class'), length($3)) = $3)
             ORDER BY c.relname LIMIT 8193",
        )
        .bind(&self.config.schema)
        .bind(TABLE_MARKER)
        .bind(RETIRED_LOCAL_INDEX_PREFIX)
        .fetch_all(&mut *conn)
        .await?;
        if relations.len() > 8192 {
            return Err(VectorPgError::new(
                409,
                "Vector store legacy index listing exceeds its migration safety budget",
            ));
        }
        for relation in relations {
            let table = qualified(&self.config.schema, &relation);
            let occupied: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS (SELECT 1 FROM ONLY {table} LIMIT 1)"
            ))
            .fetch_one(&mut *conn)
            .await?;
            if occupied {
                return Err(VectorPgError::new(
                    409,
                    "Vector store contains legacy rows without project ownership; migrate or remove them before enabling project-isolated vector routes",
                ));
            }
        }
        Ok(())
    }

    async fn schema_state(&self, conn: &mut PgConnection) -> Result<Option<bool>, VectorPgError> {
        Ok(sqlx::query_scalar(SCHEMA_SQL)
            .bind(&self.config.schema)
            .bind(&self.schema_marker)
            .fetch_optional(conn)
            .await?)
    }

    async fn admit_schema(&self, conn: &mut PgConnection) -> Result<(), VectorPgError> {
        if self.extension == self.config.schema {
            return Err(unowned_schema());
        }
        let schema = quote_ident(&self.config.schema);
        self.ddl_lock(conn, "schema").await?;
        match self.schema_state(conn).await? {
            Some(true) => return Ok(()),
            Some(false) => return Err(unowned_schema()),
            None => (),
        }
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&mut *conn)
            .await?;
        let comment = format!("COMMENT ON SCHEMA {schema} IS '{}'", self.schema_marker);
        sqlx::query(&comment).execute(&mut *conn).await?;
        self.require_schema(conn).await
    }

    async fn require_schema(&self, conn: &mut PgConnection) -> Result<(), VectorPgError> {
        if self.schema_state(conn).await? != Some(true) {
            return Err(unowned_schema());
        }
        Ok(())
    }

    async fn ddl_lock(&self, conn: &mut PgConnection, target: &str) -> Result<(), VectorPgError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1936876916))")
            .bind(format!("scarlett:vector:{}:{target}", self.config.schema))
            .execute(conn)
            .await?;
        Ok(())
    }

    async fn table_oid(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
    ) -> Result<Option<i64>, VectorPgError> {
        let table: Option<(i64, bool, Option<String>)> = sqlx::query_as(TABLE_SQL)
            .bind(&name.table)
            .fetch_optional(conn)
            .await?;
        match table {
            Some((oid, true, Some(comment))) if self.owns_table(name, &comment) => Ok(Some(oid)),
            Some(_) => Err(unowned_index()),
            None => Ok(None),
        }
    }

    async fn lock_index(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        oid: i64,
        mode: LockMode,
    ) -> Result<IndexState, VectorPgError> {
        let lock = format!("LOCK TABLE ONLY {} IN {} MODE", name.table, mode.sql());
        sqlx::query(&lock).execute(&mut *conn).await?;
        if self.table_oid(conn, name).await? != Some(oid) {
            return Err(unowned_index());
        }
        let (dimension, opclass): (i32, String) = sqlx::query_as(INDEX_SQL)
            .bind(oid)
            .bind(&name.metric_index)
            .bind(&self.extension)
            .bind(&name.primary)
            .fetch_optional(conn)
            .await?
            .ok_or_else(unowned_index)?;
        Ok(IndexState {
            dimension: usize::try_from(dimension)
                .ok()
                .filter(|dim| *dim > 0)
                .ok_or_else(unowned_index)?,
            metric: Metric::from_opclass(&opclass)?,
        })
    }

    async fn require_index(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        mode: LockMode,
    ) -> Result<IndexState, VectorPgError> {
        self.require_schema(conn).await?;
        let oid = self.table_oid(conn, name).await?.ok_or_else(|| {
            VectorPgError::new(404, format!("Vector index {:?} does not exist in this store; legacy relations are not adopted", name.logical))
        })?;
        self.lock_index(conn, name, oid, mode).await
    }


    pub async fn create_index(&self, body: &Value) -> Result<Value, VectorPgError> {
        let name = self.index_name(index_name(body)?)?;
        let dimension = positive_integer(&body["dimension"], "Dimension")?;
        if dimension > self.config.max_dimension {
            return Err(VectorPgError::new(
                500,
                format!(
                    "Vector dimension {dimension} exceeds configured maximum {}.",
                    self.config.max_dimension
                ),
            ));
        }
        let metric = Metric::config(&body["metric"]);
        within_budget(async {
            let mut conn = Checkout::start(&self.pool).await?;
            let mut tx = conn.begin().await?;
            self.require_schema(&mut tx).await?;
            self.ddl_lock(&mut tx, &name.table).await?;
            if let Some(oid) = self.table_oid(&mut tx, &name).await? {
                let current = self
                    .lock_index(&mut tx, &name, oid, LockMode::Exclusive)
                    .await?;
                if i64::try_from(current.dimension).ok() != Some(dimension) {
                    return Err(VectorPgError::new(
                        409,
                        format!(
                            "Vector index {:?} already exists with dimension {}",
                            name.logical, current.dimension
                        ),
                    ));
                }

                if current.metric != metric {
                    let physical = qualified(&self.config.schema, &name.metric_index);
                    sqlx::query(&format!("DROP INDEX {physical}"))
                        .execute(&mut *tx)
                        .await?;
                    self.create_metric_index(&mut tx, &name, metric).await?;
                }
            } else {
                self.create_table(&mut tx, &name, dimension, metric).await?;
            }
            tx.commit().await?;
            conn.committed = true;
            Ok(json!({"success": true}))
        })
        .await
    }

    pub async fn delete_index(&self, index_name: &str) -> Result<Value, VectorPgError> {
        let name = self.index_name(index_name)?;
        within_budget(async {
            let mut conn = Checkout::start(&self.pool).await?;
            let mut tx = conn.begin().await?;
            self.require_schema(&mut tx).await?;
            self.ddl_lock(&mut tx, &name.table).await?;
            let Some(oid) = self.table_oid(&mut tx, &name).await? else {
                tx.commit().await?;
                conn.committed = true;
                return Ok(json!({"success":true}));
            };
            {
                self.lock_index(&mut tx, &name, oid, LockMode::Exclusive).await?;
                let shared: bool = sqlx::query_scalar(&format!(
                    "SELECT EXISTS (SELECT 1 FROM ONLY {} WHERE namespace <> $1)", name.table))
                    .bind(&self.config.namespace).fetch_one(&mut *tx).await?;
                if shared {
                    return Err(VectorPgError::new(409, format!(
                        "Vector index {:?} is shared with other namespaces; deleting it would remove their rows",
                        name.logical)));
                }
                sqlx::query(&format!("DROP TABLE {}", name.table)).execute(&mut *tx).await?;
            }
            tx.commit().await?;
            conn.committed = true;
            Ok(json!({"success":true}))
        }).await
    }

    async fn create_table(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        dimension: i64,
        metric: Metric,
    ) -> Result<(), VectorPgError> {
        let ty = qualified(&self.extension, "vector");
        let primary = quote_ident(&name.primary);
        let table = &name.table;
        let ddl = format!(
            "CREATE TABLE {table} (
            vector_id text COLLATE \"C\" NOT NULL CHECK (octet_length(vector_id) <= {MAX_ID_BYTES}),
            embedding {ty}({dimension}) NOT NULL, metadata jsonb NOT NULL,
            namespace varchar(255) COLLATE \"C\" NOT NULL,
            CONSTRAINT {primary} PRIMARY KEY (namespace, vector_id))"
        );
        sqlx::query(&ddl).execute(&mut *conn).await?;
        self.create_metric_index(conn, name, metric).await?;
        let comment = self.table_marker(name).replace('\'', "''");
        let marker = format!("COMMENT ON TABLE {table} IS '{comment}'");
        sqlx::query(&marker).execute(conn).await?;
        Ok(())
    }

    async fn create_metric_index(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        metric: Metric,
    ) -> Result<(), VectorPgError> {
        let physical = quote_ident(&name.metric_index);
        let opclass = qualified(&self.extension, metric.opclass());
        let table = &name.table;
        let sql = format!(
            "CREATE INDEX {physical} ON {table} USING ivfflat (embedding {opclass}) WITH (lists=100)"
        );
        sqlx::query(&sql).execute(conn).await?;
        Ok(())
    }


    pub async fn describe_index(&self, index_name: &str) -> Result<Value, VectorPgError> {
        let name = self.index_name(index_name)?;
        within_budget(async {
            let mut conn = Checkout::start(&self.pool).await?;
            let mut tx = conn.begin().await?;
            let state = self.require_index(&mut tx, &name, LockMode::Read).await?;
            let sql = format!(
                "SELECT count(*) FROM ONLY {} WHERE namespace = $1",
                name.table
            );
            let count: i64 = sqlx::query_scalar(&sql)
                .bind(&self.config.namespace)
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            conn.committed = true;
            Ok(json!({"dimension":state.dimension,"count":count,"metric":state.metric.name()}))
        })
        .await
    }

    pub async fn list_indexes(&self) -> Result<Value, VectorPgError> {
        const MAX_INDEXES: usize = 8192;
        within_budget(async {
            let mut conn = Checkout::start(&self.pool).await?;
            let mut tx = conn.begin().await?;
            self.require_schema(&mut tx).await?;
            let project_prefix = self
                .project_id
                .map(|project| format!("{PROJECT_TABLE_PREFIX}{project};"));
            let candidates: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT c.relname::text, obj_description(c.oid, 'pg_class') FROM pg_class c
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = $1 AND c.relkind = 'r' AND c.relowner = n.nspowner
                   AND (obj_description(c.oid, 'pg_class') = $2 OR
                        left(obj_description(c.oid, 'pg_class'), length($3)) = $3)
                   AND ($4::text IS NULL OR
                        left(obj_description(c.oid, 'pg_class'), length($4)) = $4)
                   AND ($4::text IS NOT NULL OR
                        left(obj_description(c.oid, 'pg_class'), length($3)) IS DISTINCT FROM $3)
                 ORDER BY c.relname LIMIT $5",
            )
            .bind(&self.config.schema)
            .bind(TABLE_MARKER)
            .bind(PROJECT_TABLE_PREFIX)
            .bind(project_prefix)
            .bind(MAX_INDEXES as i64 + 1)
            .fetch_all(&mut *tx)
            .await?;
            if candidates.len() > MAX_INDEXES {
                return Err(VectorPgError::new(
                    413,
                    "Vector index listing exceeds its size budget",
                ));
            }
            let mut names = Vec::with_capacity(candidates.len());
            for (relation, comment) in candidates {
                let comment = comment.as_deref().ok_or_else(unowned_index)?;
                if let Some(project) = self.project_id {
                    let Some((owner, logical)) = comment
                        .strip_prefix(PROJECT_TABLE_PREFIX)
                        .and_then(|value| value.split_once(';'))
                    else {
                        return Err(unowned_index());
                    };
                    if uuid::Uuid::parse_str(owner).ok() != Some(project) {
                        continue;
                    }
                    let name = self.index_name(logical).map_err(|_| unowned_index())?;
                    if name.relation != relation || !self.owns_table(&name, comment) {
                        return Err(unowned_index());
                    }
                    names.push(logical.to_owned());
                } else {
                    names.push(relation);
                }
            }
            if self.project_id.is_some() {
                names.sort();
                names.dedup();
            }
            tx.commit().await?;
            conn.committed = true;
            Ok(json!(names))
        })
        .await
    }

    pub fn list_vectors(&self) -> Value {
        json!({"vectors":[{"name":self.config.store_name,"id":self.config.store_name,"type":"PgVector"}]})
    }
}

enum LockMode {
    Read,
    Write,
    Exclusive,
}

impl LockMode {
    fn sql(self) -> &'static str {
        match self {
            Self::Read => "ACCESS SHARE",
            Self::Write => "SHARE ROW EXCLUSIVE",
            Self::Exclusive => "ACCESS EXCLUSIVE",
        }
    }
}

struct IndexState {
    dimension: usize,
    metric: Metric,
}

fn index_name(body: &Value) -> Result<&str, VectorPgError> {
    body["indexName"]
        .as_str()
        .ok_or_else(|| VectorPgError::new(500, "Invalid vector index name"))
}

fn positive_integer(value: &Value, label: &str) -> Result<i64, VectorPgError> {
    value
        .as_i64()
        .filter(|value| *value > 0)
        .or_else(|| {
            let value = value.as_f64()?;
            (value > 0.0 && value < i64::MAX as f64 && value.fract() == 0.0).then_some(value as i64)
        })
        .ok_or_else(|| VectorPgError::new(500, format!("{label} must be a positive integer")))
}




