//! Wire parity for the remote `/embeddings` call against `parity/remote.json`:
//! the request body must match the recorded bytes, the pinned headers must match,
//! and the response must map to vectors in array order.

use mastra_embed::remote::{parse_embeddings, request_body, request_headers};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/remote.json");
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

fn str_field<'a>(value: &'a Value, what: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    value
        .as_str()
        .ok_or_else(|| format!("{what} must be a string").into())
}

#[test]
fn request_body_matches_recorded_wire_bytes() -> TestResult {
    let doc = oracle()?;
    for provider in ["compat", "openai"] {
        let recorded = &doc[provider]["request"];
        let body = str_field(&recorded["body"], "body")?;
        let parsed: Value = serde_json::from_str(body)?;
        let model = str_field(&parsed["model"], "model")?;
        let input: Vec<String> = parsed["input"]
            .as_array()
            .ok_or("input must be an array")?
            .iter()
            .map(|v| str_field(v, "input entry").map(str::to_owned))
            .collect::<Result<_, _>>()?;
        assert_eq!(request_body(model, &input), body, "{provider} body bytes");
    }
    Ok(())
}

#[test]
fn pinned_headers_match_recorded_request() -> TestResult {
    let doc = oracle()?;
    let recorded = &doc["compat"]["request"]["headers"];
    let key = str_field(&recorded["authorization"], "authorization")?;
    let api_key = key.strip_prefix("Bearer ").ok_or("expected Bearer token")?;
    let built = request_headers(api_key);
    for (name, value) in built {
        assert_eq!(
            value,
            str_field(&recorded[name], name)?,
            "{name} header value"
        );
    }
    Ok(())
}

#[test]
fn response_maps_in_array_order_not_index_order() -> TestResult {
    // Items are deliberately listed with descending `index`; the original maps
    // `data` as received, so the output follows the array, not the index.
    let body = json!({
        "data": [
            {"embedding": [0.5, -0.5, 1.0], "index": 1},
            {"embedding": [0.25, -0.5, 1.0], "index": 0},
        ],
        "usage": {"prompt_tokens": 3},
    })
    .to_string();
    let parsed = parse_embeddings(&body)?;
    assert_eq!(parsed, vec![vec![0.5, -0.5, 1.0], vec![0.25, -0.5, 1.0]]);
    Ok(())
}

#[test]
fn response_matches_recorded_embeddings() -> TestResult {
    let doc = oracle()?;
    let recorded = doc["compat"]["embeddings"]
        .as_array()
        .ok_or("embeddings must be an array")?;
    let data: Vec<Value> = recorded.iter().map(|e| json!({ "embedding": e })).collect();
    let body = json!({ "data": data }).to_string();
    let parsed = parse_embeddings(&body)?;
    let want: Vec<Vec<f64>> = recorded
        .iter()
        .map(|e| {
            e.as_array()
                .ok_or("embedding must be an array")
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
        })
        .collect::<Result<_, _>>()?;
    assert_eq!(parsed, want);
    Ok(())
}
