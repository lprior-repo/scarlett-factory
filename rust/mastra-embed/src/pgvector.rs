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
    // `$1` minScore and `$2` topK precede the filter binds, so the first is `$3`.
    let idx = values.len() + 2;
    Ok(if kind == "string" || kind == "boolean" {
        format!("(jsonb_typeof({json}) = '{kind}' AND {text} = ${idx}::text)")
    } else {
        format!("(jsonb_typeof({json}) = '{kind}' AND {json} = ${idx}::jsonb)")
    })
}

fn render_filter(filter: &Filter, values: &mut Vec<Value>) -> Result<String, Error> {
    match filter {
        Filter::Eq { key, value } => {
            let (json, text) = key_exprs(key)?;
            typed_equality(&json, &text, values, value)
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
                joined.push_str(&render_branch(branch, values, *op)?);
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
) -> Result<String, Error> {
    if entries.is_empty() {
        return Err(Error::EmptyBranch(match parent {
            LogicalOp::And => "and",
            LogicalOp::Or => "or",
        }));
    }
    let mut rendered = Vec::with_capacity(entries.len());
    for entry in entries {
        rendered.push(render_filter(entry, values)?);
    }
    if rendered.len() == 1 {
        Ok(rendered.swap_remove(0))
    } else {
        Ok(format!("({})", rendered.join(" AND ")))
    }
}

/// `buildFilterQuery`'s WHERE body (without the `WHERE` keyword) and its bind
/// values. Values are appended after `$1` (minScore) and `$2` (topK); the
/// returned values start at index 0 for `$3`.
fn filter_clause(filter: &[Filter]) -> Result<(String, Vec<Value>), Error> {
    let mut values = Vec::new();
    let mut parts = Vec::with_capacity(filter.len());
    for entry in filter {
        parts.push(render_filter(entry, &mut values)?);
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

/// Exact (non-index-ordered) cosine query: `BEGIN`, the scored CTE, `COMMIT`.
///
/// Bind order is `$1` minScore, `$2` topK, the filter values, then the namespace.
pub fn query_statements(
    table: &str,
    vector_type: &str,
    namespace: &str,
    query_vector: &[f64],
    filter: &[Filter],
    top_k: u64,
    min_score: f64,
) -> Result<Vec<Statement>, Error> {
    let (clause, filter_values) = filter_clause(filter)?;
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
    let text = format!(
        "\n        WITH vector_scores AS (\n          SELECT vector_id as id, 1 - (embedding <=> '{vector_str}'::{vector_type}) as score, metadata\n          FROM {table}\n          WHERE namespace = ${namespace_idx}{filter_sql}\n        )\n        SELECT *\n        FROM vector_scores\n        WHERE score > $1\n        ORDER BY score DESC\n        LIMIT $2"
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
