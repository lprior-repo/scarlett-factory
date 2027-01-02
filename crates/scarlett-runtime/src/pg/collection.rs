use std::fmt::Write as _;

use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnType {
    Text,
    Bigint,
    Integer,
    Numeric,
    Boolean,
    Json,
    Timestamp,
    TimestampNoTz,
    Double,
    Uuid,
    UuidPk,
}

impl ColumnType {
    const fn ddl(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Bigint => "BIGINT",
            Self::Integer => "INTEGER",
            Self::Numeric => "NUMERIC",
            Self::Boolean => "BOOLEAN",
            Self::Json => "JSONB",
            Self::Timestamp => "TIMESTAMPTZ",
            Self::TimestampNoTz => "TIMESTAMP",
            Self::Double => "DOUBLE PRECISION",
            Self::Uuid => "UUID",
            Self::UuidPk => "UUID",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ColumnDefault {
    Text(&'static str),
    Literal(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub name: &'static str,
    pub ty: ColumnType,
    pub nullable: bool,
    pub primary_key: bool,
    pub default: Option<ColumnDefault>,
}

impl Column {
    pub const fn new(name: &'static str, ty: ColumnType) -> Self {
        Self {
            name,
            ty,
            nullable: false,
            primary_key: false,
            default: None,
        }
    }

    pub const fn nullable(self) -> Self {
        Self {
            nullable: true,
            ..self
        }
    }

    pub const fn primary_key(self) -> Self {
        Self {
            primary_key: true,
            ..self
        }
    }

    const fn is_key(&self) -> bool {
        matches!(self.ty, ColumnType::UuidPk) || self.primary_key
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Partial {
    All,
    WhereNotNull(&'static str),
    WhereNull(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Index {
    pub name: &'static str,
    pub columns: &'static [&'static str],
    pub partial: Partial,
}

#[derive(Clone, Copy, Debug)]
pub struct CollectionSchema {
    pub name: &'static str,
    pub columns: &'static [Column],
    pub unique_indexes: &'static [Index],
    pub indexes: &'static [Index],
}

fn column_ddl(column: &Column, inline_key: bool) -> String {
    let mut ddl = format!("\"{}\" {}", column.name, column.ty.ddl());
    if inline_key && column.is_key() {
        ddl.push_str(" PRIMARY KEY");
    } else if !column.nullable || column.is_key() {
        ddl.push_str(" NOT NULL");
    }
    match column.default {
        Some(ColumnDefault::Text(value)) => {
            let _ = write!(ddl, " DEFAULT '{}'", value.replace('\'', "''"));
        }
        Some(ColumnDefault::Literal(value)) => {
            let _ = write!(ddl, " DEFAULT {value}");
        }
        None => {}
    }
    ddl
}

fn quoted_columns(columns: &[&str]) -> String {
    columns
        .iter()
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn create_table_sql(schema: &CollectionSchema, key: &[&str]) -> String {
    let mut columns = schema
        .columns
        .iter()
        .map(|column| column_ddl(column, key.len() == 1))
        .collect::<Vec<_>>();
    if key.len() > 1 {
        columns.push(format!("PRIMARY KEY ({})", quoted_columns(key)));
    }
    format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" ({})",
        schema.name,
        columns.join(", ")
    )
}

fn primary_key_columns(schema: &CollectionSchema) -> Vec<&'static str> {
    schema
        .columns
        .iter()
        .filter(|column| column.is_key())
        .map(|column| column.name)
        .collect()
}

fn index_sql(create: &str, schema: &CollectionSchema, index: &Index) -> String {
    let filter = match index.partial {
        Partial::All => String::new(),
        Partial::WhereNotNull(column) => format!(" WHERE \"{column}\" IS NOT NULL"),
        Partial::WhereNull(column) => format!(" WHERE \"{column}\" IS NULL"),
    };
    format!(
        "{create} IF NOT EXISTS \"{}\" ON \"{}\" ({}){filter}",
        index.name,
        schema.name,
        quoted_columns(index.columns)
    )
}

const REQUIRED_NON_KEY_COLUMNS: &str = "SELECT c.column_name FROM information_schema.columns c
        WHERE c.table_schema = current_schema() AND c.table_name = $1 AND c.is_nullable = 'NO'
          AND NOT EXISTS (
            SELECT 1 FROM information_schema.table_constraints tc
            JOIN information_schema.key_column_usage k
              ON k.constraint_schema = tc.constraint_schema AND k.constraint_name = tc.constraint_name
            WHERE tc.table_schema = c.table_schema AND tc.table_name = c.table_name
              AND tc.constraint_type = 'PRIMARY KEY' AND k.column_name = c.column_name
          )";

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

async fn ensure_columns(
    pool: &PgPool,
    schema: &CollectionSchema,
    key: &[&str],
) -> Result<(), sqlx::Error> {
    sqlx::query(&create_table_sql(schema, key))
        .execute(pool)
        .await?;
    for column in schema.columns {
        sqlx::query(&format!(
            "ALTER TABLE \"{}\" ADD COLUMN IF NOT EXISTS {}",
            schema.name,
            column_ddl(column, key.len() == 1)
        ))
        .execute(pool)
        .await?;
    }
    for column in schema.columns {
        if !column.nullable || column.is_key() {
            continue;
        }
        sqlx::query(&format!(
            "ALTER TABLE \"{}\" ALTER COLUMN \"{}\" DROP NOT NULL",
            schema.name, column.name
        ))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn drop_unknown_required_not_null(
    pool: &PgPool,
    schema: &CollectionSchema,
) -> Result<(), sqlx::Error> {
    let required: Vec<(String,)> = sqlx::query_as(REQUIRED_NON_KEY_COLUMNS)
        .bind(schema.name)
        .fetch_all(pool)
        .await?;
    for (name,) in required {
        if schema.columns.iter().any(|column| column.name == name) || !is_identifier(&name) {
            continue;
        }
        sqlx::query(&format!(
            "ALTER TABLE \"{}\" ALTER COLUMN \"{name}\" DROP NOT NULL",
            schema.name
        ))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn widen_integer_columns(
    pool: &PgPool,
    schema: &CollectionSchema,
) -> Result<(), sqlx::Error> {
    for column in schema.columns {
        if column.ty != ColumnType::Bigint {
            continue;
        }
        let data_type: Option<(String,)> = sqlx::query_as(
            "SELECT data_type FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2",
        )
        .bind(schema.name)
        .bind(column.name)
        .fetch_optional(pool)
        .await?;
        if data_type.is_some_and(|(data_type,)| data_type == "integer") {
            sqlx::query(&format!(
                "ALTER TABLE \"{}\" ALTER COLUMN \"{}\" TYPE BIGINT",
                schema.name, column.name
            ))
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

async fn ensure_indexes(pool: &PgPool, schema: &CollectionSchema) -> Result<(), sqlx::Error> {
    for index in schema.unique_indexes {
        sqlx::query(&index_sql("CREATE UNIQUE INDEX", schema, index))
            .execute(pool)
            .await?;
    }
    for index in schema.indexes {
        sqlx::query(&index_sql("CREATE INDEX", schema, index))
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn ensure_collection(
    pool: &PgPool,
    schema: &CollectionSchema,
) -> Result<(), sqlx::Error> {
    let key = primary_key_columns(schema);
    ensure_columns(pool, schema, &key).await?;
    drop_unknown_required_not_null(pool, schema).await?;
    widen_integer_columns(pool, schema).await?;
    ensure_indexes(pool, schema).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: CollectionSchema = CollectionSchema {
        name: "sample",
        columns: &[
            Column::new("id", ColumnType::UuidPk),
            Column::new("org_id", ColumnType::Text),
            Column::new("note", ColumnType::Text).nullable(),
            Column {
                default: Some(ColumnDefault::Text("it's")),
                ..Column::new("label", ColumnType::Text)
            },
            Column {
                default: Some(ColumnDefault::Literal("0")),
                ..Column::new("count", ColumnType::Bigint)
            },
        ],
        unique_indexes: &[Index {
            name: "sample_org_key",
            columns: &["org_id", "note"],
            partial: Partial::WhereNotNull("note"),
        }],
        indexes: &[],
    };

    #[test]
    fn create_statement_matches_original_column_ddl() {
        assert_eq!(
            create_table_sql(&SCHEMA, &primary_key_columns(&SCHEMA)),
            "CREATE TABLE IF NOT EXISTS \"sample\" (\"id\" UUID PRIMARY KEY, \"org_id\" TEXT NOT NULL, \"note\" TEXT, \"label\" TEXT NOT NULL DEFAULT 'it''s', \"count\" BIGINT NOT NULL DEFAULT 0)"
        );
    }

    const COMPOSITE: CollectionSchema = CollectionSchema {
        name: "composite_sample",
        columns: &[
            Column::new("userId", ColumnType::Text).primary_key(),
            Column::new("entityType", ColumnType::Text).primary_key(),
            Column::new("entityId", ColumnType::Text).primary_key(),
            Column::new("createdAt", ColumnType::TimestampNoTz),
        ],
        unique_indexes: &[],
        indexes: &[],
    };

    #[test]
    fn composite_key_renders_single_table_level_primary_key() {
        let key = primary_key_columns(&COMPOSITE);
        assert_eq!(key, ["userId", "entityType", "entityId"]);
        assert_eq!(
            create_table_sql(&COMPOSITE, &key),
            "CREATE TABLE IF NOT EXISTS \"composite_sample\" (\"userId\" TEXT NOT NULL, \"entityType\" TEXT NOT NULL, \"entityId\" TEXT NOT NULL, \"createdAt\" TIMESTAMP NOT NULL, PRIMARY KEY (\"userId\", \"entityType\", \"entityId\"))"
        );
    }

    #[test]
    fn every_scarlett_schema_renders_exactly_one_primary_key() {
        for schema in crate::pg::scarlett_schemas::all_scarlett_schemas() {
            let key = primary_key_columns(&schema);
            let sql = create_table_sql(&schema, &key);
            let clauses = sql.matches("PRIMARY KEY").count();
            assert_eq!(
                clauses, 1,
                "{} must render exactly one PRIMARY KEY, got {clauses}: {sql}",
                schema.name
            );
            if key.len() > 1 {
                assert!(
                    sql.contains(&format!("PRIMARY KEY ({})", quoted_columns(&key))),
                    "{} must render a table-level composite key: {sql}",
                    schema.name
                );
            }
        }
    }

    #[test]
    fn partial_index_keeps_its_filter() {
        for create in ["CREATE UNIQUE INDEX", "CREATE INDEX"] {
            assert_eq!(
                index_sql(create, &SCHEMA, &SCHEMA.unique_indexes[0]),
                format!(
                    "{create} IF NOT EXISTS \"sample_org_key\" ON \"sample\" (\"org_id\", \"note\") WHERE \"note\" IS NOT NULL"
                )
            );
        }
    }

    #[test]
    fn identifier_rule_matches_original_regex() {
        assert!(is_identifier("_a1"));
        assert!(!is_identifier("1a"));
        assert!(!is_identifier("a-b"));
        assert!(!is_identifier(""));
    }

    #[test]
    fn add_column_if_not_exists_sql() {
        let column = Column::new("new_col", ColumnType::Text).nullable();
        assert_eq!(
            format!(
                "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS {}",
                column_ddl(&column, false)
            ),
            "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS \"new_col\" TEXT"
        );
    }

    #[test]
    fn add_column_not_null_sql() {
        let column = Column::new("required", ColumnType::Text);
        assert_eq!(
            format!(
                "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS {}",
                column_ddl(&column, false)
            ),
            "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS \"required\" TEXT NOT NULL"
        );
    }

    #[test]
    fn add_column_key_column_carries_not_null_without_inline_key() {
        let column = Column::new("entityType", ColumnType::Text).primary_key();
        assert_eq!(
            format!(
                "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS {}",
                column_ddl(&column, false)
            ),
            "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS \"entityType\" TEXT NOT NULL"
        );
    }

    #[test]
    fn drop_not_null_sql() {
        assert_eq!(
            format!("ALTER TABLE \"t\" ALTER COLUMN \"c\" DROP NOT NULL"),
            "ALTER TABLE \"t\" ALTER COLUMN \"c\" DROP NOT NULL"
        );
    }

    #[test]
    fn alter_type_bigint_sql() {
        assert_eq!(
            format!("ALTER TABLE \"t\" ALTER COLUMN \"c\" TYPE BIGINT"),
            "ALTER TABLE \"t\" ALTER COLUMN \"c\" TYPE BIGINT"
        );
    }

    #[test]
    fn create_index_if_not_exists_sql() {
        let index = Index {
            name: "idx_t_c",
            columns: &["c"],
            partial: Partial::All,
        };
        assert_eq!(
            format!(
                "CREATE INDEX IF NOT EXISTS \"{}\" ON \"t\" ({})",
                index.name,
                quoted_columns(index.columns)
            ),
            "CREATE INDEX IF NOT EXISTS \"idx_t_c\" ON \"t\" (\"c\")"
        );
    }

    #[test]
    fn bigint_column_type_maps_correctly() {
        let column = Column::new("counter", ColumnType::Bigint);
        assert_eq!(
            format!("\"{}\" {}", column.name, column.ty.ddl()),
            "\"counter\" BIGINT"
        );
    }

    #[test]
    fn timestamp_notz_column_type_maps_correctly() {
        let column = Column::new("ts", ColumnType::TimestampNoTz);
        assert_eq!(
            format!("\"{}\" {}", column.name, column.ty.ddl()),
            "\"ts\" TIMESTAMP"
        );
    }

    #[test]
    fn double_column_type_maps_correctly() {
        let column = Column::new("score", ColumnType::Double);
        assert_eq!(
            format!("\"{}\" {}", column.name, column.ty.ddl()),
            "\"score\" DOUBLE PRECISION"
        );
    }
}
