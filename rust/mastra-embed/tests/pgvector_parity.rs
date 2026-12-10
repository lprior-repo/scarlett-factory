//! Statement-level parity against the recorded `@mastra/pg` PgVector oracle
//! (`parity/pgvector.json`): the upsert and the exact query must produce the same
//! SQL text and bind values the original sent.

use mastra_embed::pgvector::{
    Filter, LogicalOp, QueryOptions, UpsertRow, query_statements, upsert_statements,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TABLE: &str = "\"memory_messages_384\"";
const VECTOR_TYPE: &str = "public.vector";

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/pgvector.json");
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

fn str_at<'a>(value: &'a Value, what: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    value
        .as_str()
        .ok_or_else(|| format!("{what} must be a string").into())
}

fn f64_vec(value: &Value, what: &str) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    let arr = value
        .as_array()
        .ok_or_else(|| format!("{what} must be an array"))?;
    arr.iter()
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| format!("{what} entries must be numbers"))
        })
        .collect::<Result<_, String>>()
        .map_err(Into::into)
}

/// Parses the `[a,b,c]` literal the original bound back into numbers.
fn parse_vector_literal(text: &str) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    let inner = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .ok_or("vector literal must be bracketed")?;
    inner
        .split(',')
        .map(|s| s.parse::<f64>().map_err(Into::into))
        .collect()
}

/// Converts an oracle `filter` object into the translated `Filter` shape.
fn filter_from_json(filter: &Value) -> Result<Vec<Filter>, Box<dyn std::error::Error>> {
    let obj = filter.as_object().ok_or("filter must be an object")?;
    let mut out = Vec::new();
    for (key, value) in obj {
        if key == "$and" || key == "$or" {
            let op = if key == "$and" {
                LogicalOp::And
            } else {
                LogicalOp::Or
            };
            let branches = value
                .as_array()
                .ok_or("logical operator takes an array")?
                .iter()
                .map(filter_from_json)
                .collect::<Result<Vec<_>, _>>()?;
            out.push(Filter::Logical { op, branches });
        } else {
            out.push(Filter::Eq {
                key: key.clone(),
                value: value.clone(),
            });
        }
    }
    Ok(out)
}

#[test]
fn upsert_matches_recorded_statement() -> TestResult {
    let doc = oracle()?;
    let recorded = doc["upsertStatements"]
        .as_array()
        .ok_or("upsertStatements must be an array")?;
    let insert = recorded
        .iter()
        .find(|s| str_at(&s["text"], "text").is_ok_and(|t| t.contains("INSERT INTO")))
        .ok_or("recorded INSERT missing")?;
    let bound = insert["values"]
        .as_array()
        .ok_or("values must be an array")?;
    assert!(bound.len().is_multiple_of(4), "four binds per row");

    let mut ids = Vec::new();
    let mut vectors = Vec::new();
    let mut metadata = Vec::new();
    for row in bound.chunks(4) {
        ids.push(str_at(&row[0], "id")?.to_owned());
        vectors.push(parse_vector_literal(str_at(&row[1], "vector")?)?);
        metadata.push(serde_json::from_str::<Value>(str_at(&row[2], "metadata")?)?);
    }
    let namespace = str_at(&bound[3], "namespace")?;
    let rows: Vec<UpsertRow<'_>> = ids
        .iter()
        .zip(&vectors)
        .zip(&metadata)
        .map(|((id, vector), metadata)| UpsertRow {
            id,
            vector,
            metadata,
        })
        .collect();

    let built = upsert_statements(TABLE, VECTOR_TYPE, namespace, &rows);
    let want_text: Vec<&str> = recorded
        .iter()
        .skip_while(|s| s["text"].as_str() != Some("BEGIN"))
        .filter_map(|s| s["text"].as_str())
        .collect();
    let got_text: Vec<&str> = built.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(got_text, want_text, "statement texts");
    assert_eq!(built[1].values, *bound, "INSERT binds");
    Ok(())
}

#[test]
fn query_matches_recorded_statements() -> TestResult {
    let doc = oracle()?;
    let queries = doc["queries"]
        .as_array()
        .ok_or("queries must be an array")?;
    for q in queries {
        let query_vector = f64_vec(&q["queryVector"], "queryVector")?;
        let filter = filter_from_json(&q["filter"])?;
        let top_k = q["topK"].as_u64().ok_or("topK must be an integer")?;
        let recorded = q["statements"]
            .as_array()
            .ok_or("statements must be an array")?;
        let scored = recorded.get(1).ok_or("query statement missing")?;
        let recorded_values = scored["values"]
            .as_array()
            .ok_or("values must be an array")?;
        let min_score = recorded_values
            .first()
            .and_then(Value::as_f64)
            .ok_or("minScore bind missing")?;
        let namespace = str_at(
            recorded_values.last().ok_or("namespace bind missing")?,
            "namespace",
        )?;

        let built = query_statements(
            TABLE,
            VECTOR_TYPE,
            namespace,
            &query_vector,
            &filter,
            QueryOptions {
                top_k,
                min_score,
                include_vector: false,
            },
        )?;
        let got = built.get(1).ok_or("query statement missing")?;
        assert_eq!(got.text, str_at(&scored["text"], "text")?, "query text");
        assert_eq!(got.values, *recorded_values, "query binds");
    }
    Ok(())
}
