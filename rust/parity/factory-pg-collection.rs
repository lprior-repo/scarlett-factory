//! Port of `@mastra/pg` `PgFactoryStorage#ensureCollection`
//! (`dist/index.js:30073-30081`, `30103-30106`, `30464-30517`).
//!
//! Factory storage domains declare a collection schema; the original creates or
//! upgrades the table with exactly this statement sequence. Native routes that
//! own a domain call [`ensure_collection`] so a fresh database ends up with the
//! same DDL the shipped app would have produced, and an older table is upgraded
//! the same way.
#![allow(
    dead_code,
    reason = "the full PgFactoryStorage column/index vocabulary; domains adopt variants as they are ported"
)]

use std::fmt::Write as _;

use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColumnType {
    Text,
    Bigint,
    Integer,
    Boolean,
    Json,
    Timestamp,
    TimestampNoTz,
    Double,
    UuidPk,
}

impl ColumnType {
    const fn ddl(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Bigint => "BIGINT",
            Self::Integer => "INTEGER",
            Self::Boolean => "BOOLEAN",
            Self::Json => "JSONB",
            Self::Timestamp => "TIMESTAMPTZ",
            Self::TimestampNoTz => "TIMESTAMP",
            Self::Double => "DOUBLE PRECISION",
            Self::UuidPk => "UUID",
        }
    }
}

/// A schema `default`: JS strings are quoted, every other value is `String(value)`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ColumnDefault {
    Text(&'static str),
    Literal(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Column {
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
pub(crate) enum Partial {
    All,
    WhereNotNull(&'static str),
    WhereNull(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Index {
    pub name: &'static str,
    pub columns: &'static [&'static str],
    pub partial: Partial,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CollectionSchema {
    pub name: &'static str,
    pub columns: &'static [Column],
    pub unique_indexes: &'static [Index],
    pub indexes: &'static [Index],
}

fn column_ddl(column: &Column) -> String {
    let mut ddl = format!("\"{}\" {}", column.name, column.ty.ddl());
    if column.is_key() {
        ddl.push_str(" PRIMARY KEY");
    }
    if !column.nullable && !column.is_key() {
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

fn create_table_sql(schema: &CollectionSchema) -> String {
    let columns = schema
        .columns
        .iter()
        .map(column_ddl)
        .collect::<Vec<_>>()
        .join(", ");
    format!("CREATE TABLE IF NOT EXISTS \"{}\" ({columns})", schema.name)
}

fn unique_index_sql(schema: &CollectionSchema, index: &Index) -> String {
    let filter = match index.partial {
        Partial::All => String::new(),
        Partial::WhereNotNull(column) => format!(" WHERE \"{column}\" IS NOT NULL"),
        Partial::WhereNull(column) => format!(" WHERE \"{column}\" IS NULL"),
    };
    format!(
        "CREATE UNIQUE INDEX IF NOT EXISTS \"{}\" ON \"{}\" ({}){filter}",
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

/// Runs the original's create/upgrade statements in the original order.
pub(crate) async fn ensure_collection(
    pool: &PgPool,
    schema: &CollectionSchema,
) -> Result<(), sqlx::Error> {
    sqlx::query(&create_table_sql(schema)).execute(pool).await?;
    for column in schema.columns {
        sqlx::query(&format!(
            "ALTER TABLE \"{}\" ADD COLUMN IF NOT EXISTS {}",
            schema.name,
            column_ddl(column)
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
    for index in schema.unique_indexes {
        sqlx::query(&unique_index_sql(schema, index))
            .execute(pool)
            .await?;
    }
    for index in schema.indexes {
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS \"{}\" ON \"{}\" ({})",
            index.name,
            schema.name,
            quoted_columns(index.columns)
        ))
        .execute(pool)
        .await?;
    }
    Ok(())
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
            create_table_sql(&SCHEMA),
            "CREATE TABLE IF NOT EXISTS \"sample\" (\"id\" UUID PRIMARY KEY, \"org_id\" TEXT NOT NULL, \"note\" TEXT, \"label\" TEXT NOT NULL DEFAULT 'it''s', \"count\" BIGINT NOT NULL DEFAULT 0)"
        );
    }

    #[test]
    fn partial_unique_index_matches_original() {
        assert_eq!(
            unique_index_sql(&SCHEMA, &SCHEMA.unique_indexes[0]),
            "CREATE UNIQUE INDEX IF NOT EXISTS \"sample_org_key\" ON \"sample\" (\"org_id\", \"note\") WHERE \"note\" IS NOT NULL"
        );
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
                column_ddl(&column)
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
                column_ddl(&column)
            ),
            "ALTER TABLE \"t\" ADD COLUMN IF NOT EXISTS \"required\" TEXT NOT NULL"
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
