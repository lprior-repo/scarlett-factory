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

fn units(value: &Value) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    value
        .as_array()
        .ok_or("inputUnits entry must be an array of code units")?
        .iter()
        .map(|n| {
            let n = n.as_u64().ok_or("code unit must be an unsigned integer")?;
            Ok(u16::try_from(n)?)
        })
        .collect()
}

#[test]
fn request_body_matches_recorded_wire_bytes() -> TestResult {
    // The plain captures and the escaped capture (lone surrogates, controls,
    // quotes, U+2028, DEL) must all reproduce the original's bytes exactly.
    let doc = oracle()?;
    for provider in ["compat", "openai", "compatEscaped"] {
        let recorded = &doc[provider]["request"];
        let body = str_field(&recorded["body"], "body")?;
        let model = str_field(&recorded["model"], "model")?;
        let inputs: Vec<Vec<u16>> = recorded["inputUnits"]
            .as_array()
            .ok_or("inputUnits must be an array")?
            .iter()
            .map(units)
            .collect::<Result<_, _>>()?;
        let refs: Vec<&[u16]> = inputs.iter().map(Vec::as_slice).collect();
        assert_eq!(request_body(model, &refs), body, "{provider} body bytes");
    }
    Ok(())
}

#[test]
fn request_headers_match_recorded_request_for_every_provider() -> TestResult {
    // Every recorded header of every capture must be reproduced with its exact value,
    // including the per-provider User-Agent.
    use mastra_embed::remote::Provider;
    let doc = oracle()?;
    for (provider_key, provider) in [
        ("compat", Provider::OpenAiCompatible),
        ("openai", Provider::OpenAi),
        ("compatEscaped", Provider::OpenAiCompatible),
    ] {
        let recorded = doc[provider_key]["request"]["headers"]
            .as_object()
            .ok_or("headers must be an object")?;
        let authorization = str_field(&recorded["authorization"], "authorization")?;
        let api_key = authorization
            .strip_prefix("Bearer ")
            .ok_or("expected Bearer token")?;
        let built = request_headers(provider, api_key);
        assert_eq!(built.len(), recorded.len(), "{provider_key} header count");
        for (name, value) in built {
            assert_eq!(
                value,
                str_field(&recorded[name], name)?,
                "{provider_key} {name} header value"
            );
        }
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
