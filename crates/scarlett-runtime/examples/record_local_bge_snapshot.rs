use std::fmt::Write as _;

use ort::session::Session;
use ort::value::Tensor;
use serde_json::Value;
use tokenizers::{PaddingParams, PaddingStrategy, Tokenizer, TruncationParams};

#[path = "../tests/fixture_yaml.rs"]
mod fixture_yaml;

const MAX_LENGTH: usize = 512;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dylib = std::env::var("SCARLETT_EMBED_ORT_DYLIB")?;
    let model_dir = match std::env::var_os("SCARLETT_EMBED_MODEL_DIR") {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::path::PathBuf::from(std::env::var("HOME")?)
            .join(".cache/scarlett/fastembed-models/fast-bge-small-en-v1.5"),
    };
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/embed/fixtures/local_bge_snapshot.yaml"
    );
    let doc: Value = fixture_yaml::read(fixture)?;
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

    ort::init_from(dylib).commit()?;
    let mut tokenizer =
        Tokenizer::from_file(model_dir.join("tokenizer.json")).map_err(|e| e.to_string())?;
    tokenizer
        .with_truncation(Some(TruncationParams {
            max_length: MAX_LENGTH,
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
    tokenizer.with_padding(Some(PaddingParams {
        strategy: PaddingStrategy::Fixed(MAX_LENGTH),
        ..Default::default()
    }));
    let encodings = tokenizer
        .encode_batch(corpus.clone(), true)
        .map_err(|e| e.to_string())?;
    let rows = encodings.len();
    let ids: Vec<i64> = encodings
        .iter()
        .flat_map(|e| e.get_ids().iter().map(|&x| i64::from(x)))
        .collect();
    let mask: Vec<i64> = encodings
        .iter()
        .flat_map(|e| e.get_attention_mask().iter().map(|&x| i64::from(x)))
        .collect();
    let types = vec![0_i64; rows * MAX_LENGTH];

    let session = Session::builder()?.commit_from_file(model_dir.join("model_optimized.onnx"))?;
    let outputs = session.run(ort::inputs![
        "input_ids" => Tensor::from_array(([rows, MAX_LENGTH], ids))?,
        "attention_mask" => Tensor::from_array(([rows, MAX_LENGTH], mask))?,
        "token_type_ids" => Tensor::from_array(([rows, MAX_LENGTH], types))?,
    ]?)?;
    let (shape, data) = outputs["last_hidden_state"].try_extract_raw_tensor::<f32>()?;
    let hidden = usize::try_from(shape[2])?;

    let text = std::fs::read_to_string(fixture)?;
    let header_end = text
        .find("\nembeddings:\n")
        .ok_or("embeddings key missing")?
        + "\nembeddings:\n".len();
    let mut out = text[..header_end].to_owned();
    for row in 0..rows {
        let start = row * MAX_LENGTH * hidden;
        let cls: Vec<f64> = data[start..start + hidden]
            .iter()
            .map(|&v| f64::from(v))
            .collect();
        let norm = cls.iter().map(|v| v * v).sum::<f64>().sqrt();
        for (i, v) in cls.iter().enumerate() {
            let lead = if i == 0 { "- - " } else { "  - " };
            writeln!(out, "{lead}{:?}", v / norm)?;
        }
    }
    std::fs::write(fixture, out)?;
    Ok(())
}
