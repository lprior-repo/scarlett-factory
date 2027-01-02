use std::fmt::Write as _;

use ort::session::Session;
use ort::value::Tensor;
use scarlett_runtime::embed::wordpiece::WordPiece;
use serde_json::Value;

#[path = "../tests/fixture_yaml.rs"]
mod fixture_yaml;

const MAX_LENGTH: usize = 512;

type Failure = Box<dyn std::error::Error>;

struct Batch {
    rows: usize,
    ids: Vec<i64>,
    mask: Vec<i64>,
    types: Vec<i64>,
}

fn model_dir() -> Result<std::path::PathBuf, Failure> {
    Ok(match std::env::var_os("SCARLETT_EMBED_MODEL_DIR") {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::path::PathBuf::from(std::env::var("HOME")?)
            .join(".cache/scarlett/fastembed-models/fast-bge-small-en-v1.5"),
    })
}

fn read_corpus(fixture: &str) -> Result<Vec<String>, Failure> {
    let doc: Value = fixture_yaml::read(fixture)?;
    doc.get("corpus")
        .and_then(Value::as_array)
        .ok_or("corpus missing")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(String::from)
                .ok_or_else(|| Failure::from("corpus entry must be a string"))
        })
        .collect()
}

fn encode_corpus(model_dir: &std::path::Path, corpus: &[String]) -> Result<Batch, Failure> {
    let bytes = std::fs::read(model_dir.join("tokenizer.json"))?;
    let tokenizer = WordPiece::from_bytes(&bytes, MAX_LENGTH, 0)?;
    let encodings = corpus
        .iter()
        .map(|text| tokenizer.encode(text))
        .collect::<Result<Vec<_>, _>>()?;
    let widen = |values: &[u32]| values.iter().map(|&x| i64::from(x)).collect::<Vec<_>>();
    Ok(Batch {
        rows: encodings.len(),
        ids: encodings.iter().flat_map(|e| widen(&e.ids)).collect(),
        mask: encodings
            .iter()
            .flat_map(|e| widen(&e.attention_mask))
            .collect(),
        types: encodings.iter().flat_map(|e| widen(&e.type_ids)).collect(),
    })
}

fn cls_embeddings(model_dir: &std::path::Path, batch: Batch) -> Result<Vec<Vec<f64>>, Failure> {
    let rows = batch.rows;
    let session = Session::builder()?.commit_from_file(model_dir.join("model_optimized.onnx"))?;
    let outputs = session.run(ort::inputs![
        "input_ids" => Tensor::from_array(([rows, MAX_LENGTH], batch.ids))?,
        "attention_mask" => Tensor::from_array(([rows, MAX_LENGTH], batch.mask))?,
        "token_type_ids" => Tensor::from_array(([rows, MAX_LENGTH], batch.types))?,
    ]?)?;
    let (shape, data) = outputs
        .get("last_hidden_state")
        .ok_or("last_hidden_state missing")?
        .try_extract_raw_tensor::<f32>()?;
    let hidden = usize::try_from(*shape.get(2).ok_or("output is not rank 3")?)?;
    (0..rows)
        .map(|row| {
            let start = row * MAX_LENGTH * hidden;
            let cls: Vec<f64> = data
                .get(start..start + hidden)
                .ok_or_else(|| Failure::from("output shorter than the batch"))?
                .iter()
                .map(|&v| f64::from(v))
                .collect();
            let norm = cls.iter().map(|v| v * v).sum::<f64>().sqrt();
            Ok(cls.iter().map(|v| v / norm).collect())
        })
        .collect()
}

fn main() -> Result<(), Failure> {
    let dylib = std::env::var("SCARLETT_EMBED_ORT_DYLIB")?;
    let model_dir = model_dir()?;
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/embed/fixtures/local_bge_snapshot.yaml"
    );
    let corpus = read_corpus(fixture)?;
    ort::init_from(dylib).commit()?;
    let batch = encode_corpus(&model_dir, &corpus)?;
    let embeddings = cls_embeddings(&model_dir, batch)?;

    let text = std::fs::read_to_string(fixture)?;
    let header_end = text
        .find("\nembeddings:\n")
        .ok_or("embeddings key missing")?
        + "\nembeddings:\n".len();
    let mut out = text[..header_end].to_owned();
    for row in &embeddings {
        for (i, v) in row.iter().enumerate() {
            let lead = if i == 0 { "- - " } else { "  - " };
            writeln!(out, "{lead}{v:?}")?;
        }
    }
    std::fs::write(fixture, out)?;
    Ok(())
}
