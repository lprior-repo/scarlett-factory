//! Differential parity for the message chunker against `parity/chunk.json`, which
//! `parity/gen-chunk-oracle.mjs` produced by running the original's own functions.

use mastra_embed::chunk::{chunk_message_text, hash64, message_vector_id, resolve_max_chunk_chars};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/chunk.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn units(value: &Value) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    value
        .as_array()
        .ok_or("units must be an array of code units")?
        .iter()
        .map(|n| {
            let n = n.as_u64().ok_or("code unit must be an unsigned integer")?;
            Ok(u16::try_from(n)?)
        })
        .collect()
}

#[test]
fn chunking_matches_original_for_every_case() -> TestResult {
    let doc = oracle()?;
    let cases = doc["chunk"].as_array().ok_or("chunk must be an array")?;
    assert!(cases.len() > 400, "oracle must include the fuzz corpus");
    for case in cases {
        let input = units(&case["units"])?;
        let max = usize::try_from(case["max"].as_u64().ok_or("max")?)?;
        let want: Vec<Vec<u16>> = case["chunks"]
            .as_array()
            .ok_or("chunks")?
            .iter()
            .map(units)
            .collect::<Result<_, _>>()?;
        assert_eq!(
            chunk_message_text(&input, max),
            want,
            "units={input:?} max={max}"
        );
    }
    Ok(())
}

#[test]
fn chunk_boundary_inside_surrogate_pair_is_preserved() -> TestResult {
    // "😀" is two code units; a 1-unit ceiling splits it, as the original does.
    let chunks = chunk_message_text(&[0xD83D, 0xDE00], 1);
    assert_eq!(chunks, vec![vec![0xD83D], vec![0xDE00]]);
    Ok(())
}

#[test]
fn resolve_matches_original_including_errors() -> TestResult {
    let doc = oracle()?;
    for case in doc["resolve"].as_array().ok_or("resolve")? {
        let explicit = case["maxChunkChars"].as_f64();
        let tokens = case["maxInputTokens"].as_f64();
        let got = resolve_max_chunk_chars(explicit, tokens);
        match case.get("error") {
            Some(_) => assert!(got.is_err(), "{case} must be rejected"),
            None => {
                let want = usize::try_from(case["value"].as_u64().ok_or("value")?)?;
                assert_eq!(got?, want, "{case}");
            }
        }
    }
    Ok(())
}

#[test]
fn hash64_matches_xxhash_wasm() -> TestResult {
    let doc = oracle()?;
    for case in doc["hash"].as_array().ok_or("hash")? {
        let input = units(&case["units"])?;
        assert_eq!(
            hash64(&input),
            case["hex"].as_str().ok_or("hex")?,
            "{input:?}"
        );
    }
    Ok(())
}

#[test]
fn vector_ids_match_original() -> TestResult {
    let doc = oracle()?;
    for case in doc["vector"].as_array().ok_or("vector")? {
        let id = case["id"].as_str().ok_or("id")?;
        let index = usize::try_from(case["index"].as_u64().ok_or("index")?)?;
        assert_eq!(
            message_vector_id(id, index),
            case["value"].as_str().ok_or("value")?,
            "id={id:?} index={index}"
        );
    }
    Ok(())
}
