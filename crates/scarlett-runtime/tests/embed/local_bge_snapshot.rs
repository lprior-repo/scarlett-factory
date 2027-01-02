use std::num::NonZeroU32;
use std::path::PathBuf;

use scarlett_runtime::embed::local::LocalBge;
use scarlett_runtime::embed::semantic_index::{LocalEmbedderIdentity, VectorIndexMarker};
use serde_json::Value;
#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SNAPSHOT_TOLERANCE: f64 = 1e-3;

fn path_or_home_default(key: &str, default: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = std::env::var_os(key) {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME").ok_or("HOME must be set when no override is given")?;
    Ok(PathBuf::from(home).join(default))
}

fn required_native_library(key: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let path = std::env::var_os(key).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{key} must point to a native ONNX Runtime shared library"),
        )
    })?;
    Ok(PathBuf::from(path))
}

fn snapshot() -> Result<Value, Box<dyn std::error::Error>> {
    fixture_yaml::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/embed/fixtures/local_bge_snapshot.yaml"
    ))
}

fn descriptor() -> Result<Value, Box<dyn std::error::Error>> {
    fixture_yaml::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/embed/fixtures/local-artifact.yaml"
    ))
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

fn parse_digest(hex: &str) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err(format!(
            "descriptor digest must be 64 hex characters, got {}",
            bytes.len()
        )
        .into());
    }
    let mut digest = [0u8; 32];
    for (byte, pair) in digest.iter_mut().zip(bytes.chunks(2)) {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or("non-hex digest character")?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or("non-hex digest character")?;
        *byte = (hi as u8) << 4 | lo as u8;
    }
    Ok(digest)
}

fn cosine(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
#[ignore = "requires a local ONNX Runtime library via SCARLETT_EMBED_ORT_DYLIB"]
fn batch_embeddings_match_individual_inputs_in_order() -> TestResult {
    let model = LocalBge::load(
        &path_or_home_default(
            "SCARLETT_EMBED_MODEL_DIR",
            ".cache/scarlett/fastembed-models/fast-bge-small-en-v1.5",
        )?,
        &required_native_library("SCARLETT_EMBED_ORT_DYLIB")?,
    )?;
    let texts = ["red apple", "ocean waves", "rust programming"];
    let batch = model.embed(&texts)?;
    assert_eq!(batch.len(), texts.len());
    assert!(model.embed::<&str>(&[])?.is_empty());
    let individual = texts
        .iter()
        .map(|text| model.embed(&[*text]).map(|mut result| result.remove(0)))
        .collect::<Result<Vec<_>, _>>()?;
    assert_ne!(individual[0], individual[1]);
    assert_ne!(individual[1], individual[2]);
    for (batched, single) in batch.iter().zip(&individual) {
        assert_eq!(batched.len(), single.len());
        for (actual, expected) in batched.iter().zip(single) {
            assert!((actual - expected).abs() < SNAPSHOT_TOLERANCE);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a local ONNX Runtime library via SCARLETT_EMBED_ORT_DYLIB"]
fn local_bge_matches_recorded_snapshot() -> TestResult {
    let desc = descriptor()?;
    let model = LocalBge::load(
        &path_or_home_default(
            "SCARLETT_EMBED_MODEL_DIR",
            ".cache/scarlett/fastembed-models/fast-bge-small-en-v1.5",
        )?,
        &required_native_library("SCARLETT_EMBED_ORT_DYLIB")?,
    )?;

    let expected_dimension: u32 = desc["dimension"]
        .as_u64()
        .ok_or("descriptor dimension missing")?
        .try_into()
        .map_err(|_| "descriptor dimension out of range")?;
    let dimension = model.dimension().get();
    assert_eq!(
        dimension, expected_dimension,
        "loader dimension disagrees with descriptor"
    );
    let expected_digest = parse_digest(
        desc["embedding_space_sha256"]
            .as_str()
            .ok_or("descriptor digest missing")?,
    )?;
    assert_eq!(
        model.embedding_space_sha256(),
        expected_digest,
        "loader embedding space digest disagrees with descriptor"
    );
    let selector = desc["selector"]
        .as_str()
        .ok_or("descriptor selector missing")?;
    assert_eq!(
        model.model_name(),
        Some(selector),
        "artifact-declared model name disagrees with descriptor selector"
    );

    let identity = LocalEmbedderIdentity::new(
        selector,
        expected_digest,
        NonZeroU32::new(expected_dimension).ok_or("zero dimension")?,
    )?;
    let comment = VectorIndexMarker::Local(identity).table_comment();
    assert_eq!(
        VectorIndexMarker::parse(&comment)?,
        VectorIndexMarker::Local(identity)
    );

    let doc = snapshot()?;
    let snapshot_model = doc["model"].as_str().ok_or("snapshot model missing")?;
    let descriptor_snapshot_model = desc["snapshot_model"]
        .as_str()
        .ok_or("descriptor snapshot model missing")?;
    assert_eq!(
        snapshot_model, descriptor_snapshot_model,
        "snapshot model disagrees with descriptor"
    );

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
    assert_eq!(actual.len(), corpus.len());
    let mut overall_max_abs = 0.0_f64;
    let mut worst_text = String::new();
    let mut min_cosine = f64::MAX;
    for (i, (text, exp)) in corpus.iter().zip(expected).enumerate() {
        let exp = as_f64_vec(exp)?;
        let got = &actual[i];
        assert_eq!(got.len(), exp.len(), "dimension mismatch for {text:?}");
        let max_abs = got
            .iter()
            .zip(&exp)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f64, f64::max);
        let cos = cosine(got, &exp);
        if cos < min_cosine {
            min_cosine = cos;
        }
        if max_abs > overall_max_abs {
            overall_max_abs = max_abs;
            worst_text = text.clone();
        }
        assert!(
            max_abs < SNAPSHOT_TOLERANCE,
            "max abs diff {max_abs} >= {SNAPSHOT_TOLERANCE} for {text:?}"
        );
    }
    println!(
        "snapshot precision: max_abs={overall_max_abs:.3e} (worst {worst_text:?}), min_cosine={min_cosine:.9}"
    );
    Ok(())
}
