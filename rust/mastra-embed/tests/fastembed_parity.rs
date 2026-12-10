//! Parity against the recorded `@mastra/fastembed` oracle (`parity/fastembed_small.json`).
//! Needs the fastembed model directory and the ONNX Runtime shared library. Both
//! default to the locations on this workstation; override with
//!   MASTRA_EMBED_MODEL_DIR=<.../fast-bge-small-en-v1.5>
//!   MASTRA_EMBED_ORT_DYLIB=<.../libonnxruntime.so.1>
//! A missing file fails the test rather than skipping it.

use std::path::PathBuf;

use mastra_embed::local::LocalBge;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Override from `key`, else `default` under `$HOME`.
fn path_or_home_default(key: &str, default: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = std::env::var_os(key) {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME").ok_or("HOME must be set when no override is given")?;
    Ok(PathBuf::from(home).join(default))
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
fn local_bge_matches_fastembed_oracle() -> TestResult {
    let model = LocalBge::load(
        &path_or_home_default(
            "MASTRA_EMBED_MODEL_DIR",
            ".cache/mastra/fastembed-models/fast-bge-small-en-v1.5",
        )?,
        &path_or_home_default(
            "MASTRA_EMBED_ORT_DYLIB",
            "src/Scarlett/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1",
        )?,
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
        let max_abs = got
            .iter()
            .zip(&exp)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f64, f64::max);
        assert!(
            max_abs < 1e-5,
            "max abs diff {max_abs} >= 1e-5 for {text:?}"
        );
    }
    Ok(())
}
