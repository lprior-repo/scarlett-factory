//! Parity against the recorded `@mastra/fastembed` oracle (`parity/fastembed_small.json`).
//! Ignored by default: needs the model directory and the ONNX Runtime shared library.
//!   MASTRA_EMBED_MODEL_DIR=~/.cache/mastra/fastembed-models/fast-bge-small-en-v1.5
//!   MASTRA_EMBED_ORT_DYLIB=<.../libonnxruntime.so.1>
//!   cargo test --test fastembed_parity -- --ignored

use std::path::PathBuf;

use mastra_embed::local::LocalBge;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn env_path(key: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{key} must be set for this test").into())
}

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/fastembed_small.json");
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

fn as_f64_vec(value: &Value) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    let arr = value.as_array().ok_or("embedding must be an array")?;
    arr.iter()
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| "embedding value must be a number".into())
        })
        .collect()
}

#[test]
#[ignore = "requires MASTRA_EMBED_MODEL_DIR and MASTRA_EMBED_ORT_DYLIB"]
fn local_bge_matches_fastembed_oracle() -> TestResult {
    let model = LocalBge::load(
        &env_path("MASTRA_EMBED_MODEL_DIR")?,
        &env_path("MASTRA_EMBED_ORT_DYLIB")?,
    )?;

    let doc = oracle()?;
    let corpus: Vec<String> = doc["corpus"]
        .as_array()
        .ok_or("corpus missing")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or("corpus entry must be a string")
        })
        .collect::<Result<_, _>>()?;
    let expected = doc["embeddings"].as_array().ok_or("embeddings missing")?;
    assert_eq!(corpus.len(), expected.len());

    let actual = model.embed(&corpus)?;
    for (i, (text, exp)) in corpus.iter().zip(expected).enumerate() {
        let exp = as_f64_vec(exp)?;
        let got = &actual[i];
        assert_eq!(got.len(), exp.len(), "dimension mismatch for {text:?}");
        let dot: f64 = got.iter().zip(&exp).map(|(a, b)| a * b).sum();
        let na: f64 = got.iter().map(|a| a * a).sum::<f64>().sqrt();
        let nb: f64 = exp.iter().map(|b| b * b).sum::<f64>().sqrt();
        let cos = dot / (na * nb);
        assert!(cos >= 1.0 - 1e-5, "cosine {cos} below 1-1e-5 for {text:?}");
    }
    Ok(())
}
