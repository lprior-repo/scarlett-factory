//! SQL statement builders for `@mastra/pg` `PgVector`, byte-for-byte with the
//! original's text and bound values.
//!
//! Source (installed dist, `@mastra/pg/dist/index.js`):
//! - upsert: `upsert` ~1247-1345, `MAX_UPSERT_ROWS_PER_STATEMENT` 684
//! - query (exact path): `query` ~1099-1230
//! - filter SQL: `buildFilterQuery` 612, `buildTypedEquality` 246, `$and`/`$or` 480-486,
//!   `getJsonExtractExpr`/`getTextExtractExpr` 212-221, `parseJsonPathKey` 533
//! - vector literal (default vector type): `getVectorOps` ~938
//!
//! Only statement construction lives here. Executing them (pool, `SET LOCAL`,
//! result mapping) belongs to the caller's database layer.

use std::fmt::Write as _;

use serde_json::Value;

use crate::js_number::js_number_to_string;

/// `Math.floor(65535 / 4)`: bind-parameter limit divided by four columns per row.
pub const MAX_UPSERT_ROWS_PER_STATEMENT: usize = 65_535 / 4;

/// One SQL statement and its positional bind values (`$1` is `values[0]`).
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub text: String,
    pub values: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("Field key cannot be empty")]
    EmptyKey,
    #[error("Invalid field key segment: {segment} in {key}")]
    InvalidKeySegment { key: String, segment: String },
    #[error("Filter {0} is not supported by this port")]
    UnsupportedFilter(String),
    #[error("Empty branch in ${0} condition")]
    EmptyBranch(&'static str),
    #[error("Cannot build an update with no vector or metadata")]
    NothingToUpdate,
    #[error("Cannot update or delete with an empty filter")]
    EmptyFilter,
    #[error("Cannot delete with an empty ids array")]
    EmptyIds,
}

/// Logical operator of a `$and` / `$or` filter node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalOp {
    And,
    Or,
}

/// A translated metadata filter (the shape `PGFilterTranslator` produces for
/// equality and logical filters).
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    /// `{ key: primitive }`, which the original translates to `{ key: { $eq } }`.
    Eq { key: String, value: Value },
    /// `{ key: { $ne: primitive } }`: present, non-null and not equal.
    Ne { key: String, value: Value },
    /// `{ $and: [...] }` / `{ $or: [...] }`. Each branch is one object's entries.
    Logical {
        op: LogicalOp,
        branches: Vec<Vec<Filter>>,
    },
}

/// Insert/update row for `upsert_statements`.
#[derive(Debug, Clone, Copy)]
pub struct UpsertRow<'a> {
    pub id: &'a str,
    pub vector: &'a [f64],
    pub metadata: &'a Value,
}

/// `[${v.join(",")}]`, the literal the default vector type accepts.
pub fn format_vector(vector: &[f64]) -> String {
    let mut out = String::with_capacity(2 + vector.len() * 12);
    out.push('[');
    for (i, x) in vector.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&js_number_to_string(*x));
    }
    out.push(']');
    out
}

/// A JS number as a JSON bind value: whole numbers stay integers so they compare
/// equal to integer literals, matching how `pg` serialises them.
fn js_value(x: f64) -> Value {
    if x.fract() == 0.0 && x >= i64::MIN as f64 && x <= i64::MAX as f64 {
        Value::from(x as i64)
    } else {
        serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
    }
}

/// Validates a dot-separated key and returns `(json_path_expr, text_expr)`.
fn key_exprs(key: &str) -> Result<(String, String), Error> {
    if key.is_empty() {
        return Err(Error::EmptyKey);
    }
    for segment in key.split('.') {
        let valid = segment.len() <= 63
            && segment
                .chars()
                .next()
                .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
            && segment
                .chars()
                .all(|c| c == '_' || c.is_ascii_alphanumeric());
        if !valid {
            return Err(Error::InvalidKeySegment {
                key: key.to_owned(),
                segment: segment.to_owned(),
            });
        }
    }
    let path = key.replace('.', ",");
    if key.contains('.') {
        Ok((
            format!("metadata#>'{{{path}}}'"),
            format!("metadata#>>'{{{path}}}'"),
        ))
    } else {
        Ok((
            format!("metadata->'{path}'"),
            format!("metadata->>'{path}'"),
        ))
    }
}

/// `buildTypedEquality` for the primitive values equality filters accept.
fn typed_equality(
    json: &str,
    text: &str,
    values: &mut Vec<Value>,
    value: &Value,
    base: usize,
) -> Result<String, Error> {
    let kind = match value {
        Value::Null => {
            return Ok(format!("jsonb_typeof({json}) = 'null'"));
        }
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        other => {
            return Err(Error::UnsupportedFilter(format!("equality on {other}")));
        }
    };
    values.push(value.clone());
    // `base` binds precede the filter binds, so the first filter bind is `$base + 1`.
    let idx = values.len() + base;
    Ok(if kind == "string" || kind == "boolean" {
        format!("(jsonb_typeof({json}) = '{kind}' AND {text} = ${idx}::text)")
    } else {
        format!("(jsonb_typeof({json}) = '{kind}' AND {json} = ${idx}::jsonb)")
    })
}

fn render_filter(filter: &Filter, values: &mut Vec<Value>, base: usize) -> Result<String, Error> {
    match filter {
        Filter::Eq { key, value } => {
            let (json, text) = key_exprs(key)?;
            typed_equality(&json, &text, values, value, base)
        }
        Filter::Ne { key, value } => {
            let (json, text) = key_exprs(key)?;
            let equal = typed_equality(&json, &text, values, value, base)?;
            Ok(format!(
                "(jsonb_typeof({json}) <> 'null' AND NOT ({equal}))"
            ))
        }
        Filter::Logical { op, branches } => {
            if branches.is_empty() {
                return Ok(match op {
                    LogicalOp::And => "true".to_owned(),
                    LogicalOp::Or => "false".to_owned(),
                });
            }
            let joiner = match op {
                LogicalOp::And => " AND ",
                LogicalOp::Or => " OR ",
            };
            let mut joined = String::new();
            for (i, branch) in branches.iter().enumerate() {
                if i > 0 {
                    joined.push_str(joiner);
                }
                joined.push_str(&render_branch(branch, values, *op, base)?);
            }
            Ok(format!("({joined})"))
        }
    }
}

/// One object's entries inside a logical operator: a single entry stands alone,
/// several are AND-ed inside their own parentheses.
fn render_branch(
    entries: &[Filter],
    values: &mut Vec<Value>,
    parent: LogicalOp,
    base: usize,
) -> Result<String, Error> {
    if entries.is_empty() {
        return Err(Error::EmptyBranch(match parent {
            LogicalOp::And => "and",
            LogicalOp::Or => "or",
        }));
    }
    let mut rendered = Vec::with_capacity(entries.len());
    for entry in entries {
        rendered.push(render_filter(entry, values, base)?);
    }
    if rendered.len() == 1 {
        Ok(rendered.swap_remove(0))
    } else {
        Ok(format!("({})", rendered.join(" AND ")))
    }
}

/// `buildFilterQuery`'s WHERE body (without the `WHERE` keyword) and its bind
/// values. `base` counts the binds before these: 2 for the query path (`$1`
/// minScore, `$2` topK) and 0 for delete. Returned values start at `$base + 1`.
fn filter_clause(filter: &[Filter], base: usize) -> Result<(String, Vec<Value>), Error> {
    let mut values = Vec::new();
    let mut parts = Vec::with_capacity(filter.len());
    for entry in filter {
        parts.push(render_filter(entry, &mut values, base)?);
    }
    Ok((parts.join(" AND "), values))
}

/// Upsert of `rows` into `table` (already quoted/qualified), wrapped in
/// `BEGIN` / `COMMIT`. Duplicate ids fall back to one statement per row, as the
/// original does, so later rows overwrite earlier ones deterministically.
pub fn upsert_statements(
    table: &str,
    vector_type: &str,
    namespace: &str,
    rows: &[UpsertRow<'_>],
) -> Vec<Statement> {
    let mut out = Vec::new();
    out.push(Statement {
        text: "BEGIN".to_owned(),
        values: Vec::new(),
    });

    let mut seen = std::collections::HashSet::with_capacity(rows.len());
    let has_duplicate_ids = rows.iter().any(|row| !seen.insert(row.id));

    if has_duplicate_ids {
        for row in rows {
            out.push(Statement {
                text: format!(
                    "\n            INSERT INTO {table} (vector_id, embedding, metadata, namespace)\n            VALUES ($1, $2::{vector_type}, $3::jsonb, $4)\n            ON CONFLICT (namespace, vector_id)\n            DO UPDATE SET\n              embedding = $2::{vector_type},\n              metadata = $3::jsonb\n          "
                ),
                values: vec![
                    Value::String(row.id.to_owned()),
                    Value::String(format_vector(row.vector)),
                    Value::String(row.metadata.to_string()),
                    Value::String(namespace.to_owned()),
                ],
            });
        }
    } else {
        for chunk in rows.chunks(MAX_UPSERT_ROWS_PER_STATEMENT) {
            let mut tuples = String::new();
            let mut values = Vec::with_capacity(chunk.len() * 4);
            for (i, row) in chunk.iter().enumerate() {
                if i > 0 {
                    tuples.push_str(", ");
                }
                let base = values.len();
                let _ = write!(
                    tuples,
                    "(${}, ${}::{vector_type}, ${}::jsonb, ${})",
                    base + 1,
                    base + 2,
                    base + 3,
                    base + 4
                );
                values.push(Value::String(row.id.to_owned()));
                values.push(Value::String(format_vector(row.vector)));
                values.push(Value::String(row.metadata.to_string()));
                values.push(Value::String(namespace.to_owned()));
            }
            out.push(Statement {
                text: format!(
                    "\n            INSERT INTO {table} (vector_id, embedding, metadata, namespace)\n            VALUES {tuples}\n            ON CONFLICT (namespace, vector_id)\n            DO UPDATE SET\n              embedding = EXCLUDED.embedding,\n              metadata = EXCLUDED.metadata\n          "
                ),
                values,
            });
        }
    }

    out.push(Statement {
        text: "COMMIT".to_owned(),
        values: Vec::new(),
    });
    out
}

/// Scoring and projection options for [`query_statements`].
#[derive(Debug, Clone, Copy)]
pub struct QueryOptions {
    pub top_k: u64,
    pub min_score: f64,
    pub include_vector: bool,
}

/// Exact (non-index-ordered) cosine query: `BEGIN`, the scored CTE, `COMMIT`.
///
/// Bind order is `$1` minScore, `$2` topK, the filter values, then the namespace.
pub fn query_statements(
    table: &str,
    vector_type: &str,
    namespace: &str,
    query_vector: &[f64],
    filter: &[Filter],
    options: QueryOptions,
) -> Result<Vec<Statement>, Error> {
    let QueryOptions {
        top_k,
        min_score,
        include_vector,
    } = options;
    let (clause, filter_values) = filter_clause(filter, 2)?;
    let namespace_idx = filter_values.len() + 3;

    let mut values = Vec::with_capacity(filter_values.len() + 3);
    values.push(js_value(min_score));
    values.push(Value::from(top_k));
    values.extend(filter_values);
    values.push(Value::String(namespace.to_owned()));

    let vector_str = format_vector(query_vector);
    let filter_sql = if clause.is_empty() {
        String::new()
    } else {
        format!(" AND ({clause})")
    };
    let embed_col = if include_vector { ", embedding" } else { "" };
    let text = format!(
        "\n        WITH vector_scores AS (\n          SELECT vector_id as id, 1 - (embedding <=> '{vector_str}'::{vector_type}) as score, metadata{embed_col}\n          FROM {table}\n          WHERE namespace = ${namespace_idx}{filter_sql}\n        )\n        SELECT *\n        FROM vector_scores\n        WHERE score > $1\n        ORDER BY score DESC\n        LIMIT $2"
    );

    Ok(vec![
        Statement {
            text: "BEGIN".to_owned(),
            values: Vec::new(),
        },
        Statement { text, values },
        Statement {
            text: "COMMIT".to_owned(),
            values: Vec::new(),
        },
    ])
}

/// What an `updateVector` call targets.
#[derive(Debug, Clone, Copy)]
pub enum UpdateTarget<'a> {
    /// One row by `vector_id`.
    Id(&'a str),
    /// Rows matching a non-empty filter.
    Filter(&'a [Filter]),
}

/// `updateVector`: sets the vector and/or metadata on one id or on filter matches.
/// Binds are the new vector and metadata (when given), the namespace, then the
/// id or the filter binds.
pub fn update_statement(
    table: &str,
    vector_type: &str,
    namespace: &str,
    target: UpdateTarget<'_>,
    vector: Option<&[f64]>,
    metadata: Option<&Value>,
) -> Result<Statement, Error> {
    let mut sets = Vec::with_capacity(2);
    let mut values = Vec::with_capacity(4);
    if let Some(vector) = vector {
        values.push(Value::String(format_vector(vector)));
        sets.push(format!("embedding = ${}::{vector_type}", values.len()));
    }
    if let Some(metadata) = metadata {
        values.push(Value::String(metadata.to_string()));
        sets.push(format!("metadata = ${}::jsonb", values.len()));
    }
    if sets.is_empty() {
        return Err(Error::NothingToUpdate);
    }
    values.push(Value::String(namespace.to_owned()));
    let namespace_idx = values.len();
    let where_sql = match target {
        UpdateTarget::Id(id) => {
            values.push(Value::String(id.to_owned()));
            format!(
                "namespace = ${namespace_idx} AND vector_id = ${}",
                values.len()
            )
        }
        UpdateTarget::Filter(filter) => {
            if filter.is_empty() {
                return Err(Error::EmptyFilter);
            }
            let (clause, filter_values) = filter_clause(filter, values.len())?;
            values.extend(filter_values);
            format!("namespace = ${namespace_idx} AND ({clause})")
        }
    };
    Ok(Statement {
        text: format!(
            "\n        UPDATE {table}\n        SET {}\n        WHERE {where_sql}\n      ",
            sets.join(", ")
        ),
        values,
    })
}

/// What a `deleteVectors` call targets.
#[derive(Debug, Clone, Copy)]
pub enum DeleteTarget<'a> {
    /// Rows whose `vector_id` is in the list.
    Ids(&'a [&'a str]),
    /// Rows matching a non-empty filter.
    Filter(&'a [Filter]),
    /// Every row in the namespace.
    Namespace,
}

/// `deleteVectors` against `table` within `namespace`.
pub fn delete_statement(
    table: &str,
    namespace: &str,
    target: DeleteTarget<'_>,
) -> Result<Statement, Error> {
    let namespace_value = Value::String(namespace.to_owned());
    match target {
        DeleteTarget::Ids(ids) => {
            if ids.is_empty() {
                return Err(Error::EmptyIds);
            }
            let placeholders: Vec<String> = (1..=ids.len()).map(|i| format!("${i}")).collect();
            let mut values: Vec<Value> = ids
                .iter()
                .map(|id| Value::String((*id).to_owned()))
                .collect();
            values.push(namespace_value);
            Ok(Statement {
                text: format!(
                    "DELETE FROM {table} WHERE vector_id IN ({}) AND namespace = ${}",
                    placeholders.join(", "),
                    ids.len() + 1
                ),
                values,
            })
        }
        DeleteTarget::Filter(filter) => {
            if filter.is_empty() {
                return Err(Error::EmptyFilter);
            }
            let (clause, mut values) = filter_clause(filter, 0)?;
            let namespace_idx = values.len() + 1;
            values.push(namespace_value);
            Ok(Statement {
                text: format!(
                    "DELETE FROM {table} WHERE namespace = ${namespace_idx} AND ({clause})"
                ),
                values,
            })
        }
        DeleteTarget::Namespace => Ok(Statement {
            text: format!("DELETE FROM {table} WHERE namespace = $1"),
            values: vec![namespace_value],
        }),
    }
}
