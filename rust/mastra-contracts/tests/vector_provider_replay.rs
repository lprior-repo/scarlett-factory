use mastra_contracts::vector_filter::{
    astra, azure_search, chroma, duckdb, elastic, lance, libsql, mongodb, opensearch, oracle,
    pgvector, pinecone, qdrant, s3_vectors, turbopuffer, upstash, vectorize, weaviate,
};
use serde_json::{Value, json};
use std::{error::Error, io};

// Rust Anything recordings of the original filters at Mastra f342fd8c07f68339b254d15efa4ce91028efb116.
type Translate = fn(Option<&Value>) -> Result<Option<Value>, String>;

#[derive(Clone, Copy)]
enum Wire {
    Direct,
    JsonInput,
    JsonInputAndOutput,
}

fn replay(tape: &str, translate: Translate, wire: Wire) -> Result<(), Box<dyn Error>> {
    for line in tape.lines() {
        let record: Value = serde_json::from_str(line)?;
        let args = record
            .get("args")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::other("recording has no argument array"))?;
        let input = args.first().filter(|input| !undefined(input));
        let parsed;
        let input = if let (Wire::JsonInput | Wire::JsonInputAndOutput, Some(value)) =
            (wire, input.and_then(Value::as_str))
        {
            parsed = serde_json::from_str(value)?;
            Some(&parsed)
        } else {
            input
        };
        match translate(input) {
            Ok(None) => assert!(record.get("ok").is_some_and(undefined), "{line}"),
            Ok(Some(actual)) => {
                let expected = record.get("ok").ok_or_else(|| io::Error::other(line))?;
                let parsed;
                let expected =
                    if let (Wire::JsonInputAndOutput, Some(value)) = (wire, expected.as_str()) {
                        parsed = serde_json::from_str(value)?;
                        &parsed
                    } else {
                        expected
                    };
                assert!(equivalent(&actual, expected), "{line}\nactual: {actual}");
            }
            Err(actual) => {
                let (kind, message) = actual
                    .split_once(": ")
                    .filter(|(kind, _)| {
                        matches!(
                            *kind,
                            "Error"
                                | "TypeError"
                                | "RangeError"
                                | "SyntaxError"
                                | "ValidationError"
                                | "MastraError"
                        )
                    })
                    .map_or(("Error", actual.as_str()), |parts| parts);
                assert_eq!(record["error_type"].as_str(), Some(kind), "{line}");
                assert_eq!(record["error"].as_str(), Some(message), "{line}");
            }
        }
    }
    Ok(())
}

fn undefined(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == 1 && object.get("$undefined") == Some(&Value::Bool(true))
    })
}

fn equivalent(actual: &Value, expected: &Value) -> bool {
    let mut remaining = vec![(actual, expected)];
    while let Some((actual, expected)) = remaining.pop() {
        match (actual, expected) {
            (Value::Object(actual), Value::Object(expected)) if actual.len() == expected.len() => {
                for ((key, value), (expected_key, expected_value)) in actual.iter().zip(expected) {
                    if key != expected_key {
                        return false;
                    }
                    remaining.push((value, expected_value));
                }
            }
            (Value::Array(actual), Value::Array(expected)) if actual.len() == expected.len() => {
                remaining.extend(actual.iter().zip(expected));
            }
            (Value::Number(actual), Value::Number(expected)) => {
                if actual.as_f64() != expected.as_f64() {
                    return false;
                }
            }
            (Value::Number(actual), Value::Object(expected))
                if expected.len() == 1
                    && expected.get("$num").and_then(Value::as_str) == Some("-0") =>
            {
                if !actual
                    .as_f64()
                    .is_some_and(|n| n == 0.0 && n.is_sign_negative())
                {
                    return false;
                }
            }
            _ if actual == expected => {}
            _ => return false,
        }
    }
    true
}

// The original Elasticsearch recorder wraps the translator in JSON.parse/JSON.stringify.
// Decode both sides so this test exercises the Rust translator's JSON contract, not the bridge.
#[test]
fn elastic_matches_original_json() -> Result<(), Box<dyn Error>> {
    replay(
        include_str!("../parity/vector_filter/elastic.jsonl"),
        elastic::translate,
        Wire::JsonInputAndOutput,
    )
}

// Keep the source text of each input until it reaches the Rust JSON parser,
// because the capture tool's JSON argument log otherwise erases negative zero.
#[test]
fn libsql_preserves_original_values_including_signed_zero() -> Result<(), Box<dyn Error>> {
    replay(
        include_str!("../parity/vector_filter/libsql.jsonl"),
        libsql::translate,
        Wire::JsonInput,
    )
}

#[test]
fn pgvector_preserves_original_values_including_signed_zero() -> Result<(), Box<dyn Error>> {
    replay(
        include_str!("../parity/vector_filter/pgvector.jsonl"),
        pgvector::translate,
        Wire::JsonInput,
    )
}

macro_rules! provider_replays {
    ($($provider:ident),+ $(,)?) => {$ (
        #[test]
        fn $provider() -> Result<(), Box<dyn Error>> {
            replay(
                include_str!(concat!("../parity/vector_filter/", stringify!($provider), ".jsonl")),
                $provider::translate,
                Wire::Direct,
            )
        }
    )+};
}

provider_replays!(
    astra,
    azure_search,
    chroma,
    duckdb,
    mongodb,
    opensearch,
    oracle,
    pinecone,
    qdrant,
    s3_vectors,
    turbopuffer,
    upstash,
    vectorize,
    weaviate
);

#[test]
fn qdrant_negation_keeps_the_field_path() -> Result<(), String> {
    let input = json!({"metadata": {"priority": {"$not": {"$gt": 3}}}});
    assert_eq!(
        qdrant::translate(Some(&input))?,
        Some(json!({"must": [{"must_not": [{"key": "metadata.priority", "range": {"gt": 3}}]}]})),
    );
    Ok(())
}

#[test]
fn duckdb_preserves_original_sql_literals_and_order() -> Result<(), Box<dyn Error>> {
    replay(
        include_str!("../parity/vector_filter/duckdb_edges.jsonl"),
        duckdb::translate,
        Wire::Direct,
    )
}

#[test]
fn lance_matches_original_scalar_filters_and_refuses_inline_objects() -> Result<(), Box<dyn Error>>
{
    let tape = include_str!("../parity/vector_filter/lance.jsonl");
    let mut observed_refusal = false;
    for line in tape.lines() {
        let record: Value = serde_json::from_str(line)?;
        if record["args"] == json!([{"metadata": {"$eq": {"a": 1}}}]) {
            // Upstream writes the JSON object into the SQL; native filters require a scalar there.
            assert_eq!(record["ok"], "metadata = {\"a\":1}");
            assert_eq!(
                lance::translate(record["args"].get(0)),
                Err("Error: Complex JSON values are not supported as inline SQL operands".into())
            );
            observed_refusal = true;
        } else {
            replay(line, lance::translate, Wire::Direct)?;
        }
    }
    assert!(observed_refusal);
    Ok(())
}

#[test]
fn lance_quotes_nested_fields_and_keeps_scalar_literals_inside_the_filter() -> Result<(), String> {
    assert_eq!(
        lance::translate(Some(&json!({"profile":{"display name":"O'Reilly"}})))?,
        Some(json!("profile.`display name` = 'O''Reilly'"))
    );
    for input in [
        json!({"profile":{"bad`key":{}}}),
        json!({"profile":{"bad:key":{"$gt":1}}}),
        json!({"bad\nkey":true}),
    ] {
        let result = lance::translate(Some(&input));
        assert!(
            matches!(result, Err(message) if message.contains("Field name cannot be represented safely"))
        );
    }
    assert_eq!(
        lance::translate(Some(&json!({"tag":{"$in":[["a"]]}}))),
        Err("Error: Complex JSON values are not supported as inline SQL operands".into())
    );
    assert_eq!(
        lance::translate(Some(&json!({"tag":{"$regex":42}}))),
        Err("Error: $regex operator requires a string value for field: tag".into())
    );
    Ok(())
}

#[test]
fn upstash_emits_scalar_data_and_rejects_unrepresentable_paths_and_literals() -> Result<(), String>
{
    let expected = [
        (
            json!({"array.0.nested.1.field":"O'Reilly"}),
            "array.0.nested.1.field = \"O'Reilly\"",
        ),
        (
            json!({"field":{"$eq":{"value":"yes"}}}),
            "field = '[object Object]'",
        ),
        (
            json!({"field":{"$eq":[null, ["a", 1e-7]]}}),
            "field = ',a,1e-7'",
        ),
        (json!({"value":1e30}), "value = 1e+30"),
    ];
    for (input, query) in expected {
        assert_eq!(upstash::translate(Some(&input))?, Some(json!(query)));
    }
    for path in [
        "name OR visible",
        "a..b",
        "array.01.field",
        "array.4294967295.field",
        "",
    ] {
        assert_eq!(
            upstash::translate(Some(&json!({(path): 1}))),
            Err("Error: Invalid Upstash field path".into()),
            "{path:?}"
        );
    }
    for text in ["a\nb", "a\tb", "a\0b", "a\u{0085}b"] {
        assert_eq!(
            upstash::translate(Some(&json!({"field":text}))),
            Err("Error: Control characters are not supported in Upstash filter literals".into())
        );
    }
    Ok(())
}
