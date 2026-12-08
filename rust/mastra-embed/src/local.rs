//! Local `bge-small-en-v1.5` embedder, mirroring `FlagEmbedding` in
//! `@mastra/fastembed` (`loadTokenizerFromDir`, `embed`, `getEmbeddings`,
//! `normalize`). Original: node_modules/@mastra/fastembed/dist/index.js:18407-18432
//! (tokenizer), 18466-18500 (session), 18570-18600 (embed), 18381-18384 (normalize).

use std::path::Path;
use std::sync::OnceLock;

use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use tokenizers::{
    AddedToken, PaddingDirection, PaddingParams, PaddingStrategy, Tokenizer, TruncationParams,
};

/// Token window of the model; original `loadTokenizerFromDir` default `maxLength`
/// (index.js:18482 `maxLength = 512`).
const DEFAULT_MAX_LENGTH: usize = 512;
/// Epsilon floor used by `normalize` (index.js:18382 `epsilon = 1e-12`).
const NORM_EPSILON: f64 = 1e-12;
/// Batch size used by `generateEmbeddings` / `embed` default (index.js:18608 `batchSize = 256`).
pub const DEFAULT_BATCH_SIZE: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error reading {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("tokenizer error: {0}")]
    Tokenizer(String),
    #[error("ONNX runtime error: {0}")]
    Ort(#[from] ort::Error),
    #[error("ONNX runtime library could not be initialised: {0}")]
    OrtInit(String),
    #[error("{0}")]
    Config(String),
    #[error("model produced a non-finite dense embedding value")]
    NonFinite,
    #[error("expected model output \"{name}\" with shape [{batch}, {seq}, hidden], got {shape:?}")]
    OutputShape {
        name: &'static str,
        batch: usize,
        seq: usize,
        shape: Vec<i64>,
    },
}

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Load the ONNX Runtime shared library once for this process. `ort` panics when the
/// library cannot be opened, so the load runs under `catch_unwind` and that panic becomes
/// `OrtInit`; a missing file is reported before the load is attempted.
fn init_ort(dylib: &Path) -> Result<(), Error> {
    ORT_INIT
        .get_or_init(|| {
            if !dylib.is_file() {
                return Err(format!(
                    "ONNX Runtime library not found at {}",
                    dylib.display()
                ));
            }
            let path = dylib.display().to_string();
            std::panic::catch_unwind(move || {
                ort::init_from(path)
                    .commit()
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .unwrap_or_else(|payload| Err(panic_message(payload.as_ref())))
        })
        .clone()
        .map_err(Error::OrtInit)
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "panic while loading the library".to_owned())
}

fn read_json(path: &Path) -> Result<serde_json::Value, Error> {
    let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.display().to_string(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|source| Error::Json {
        path: path.display().to_string(),
        source,
    })
}

fn tokenizer_err<E: std::fmt::Display>(e: E) -> Error {
    Error::Tokenizer(e.to_string())
}

/// Build the tokenizer exactly as `loadTokenizerFromDir` does: truncate and pad to
/// `min(512, model_max_length)`, then register special tokens from `special_tokens_map.json`.
fn load_tokenizer(model_dir: &Path) -> Result<(Tokenizer, usize), Error> {
    let config = read_json(&model_dir.join("config.json"))?;
    let tokenizer_config = read_json(&model_dir.join("tokenizer_config.json"))?;
    let tokens_map = read_json(&model_dir.join("special_tokens_map.json"))?;

    let model_max_length = match tokenizer_config.get("model_max_length") {
        None => DEFAULT_MAX_LENGTH,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| {
                Error::Config("model_max_length must be a non-negative integer".to_owned())
            })?,
    };
    let max_length = DEFAULT_MAX_LENGTH.min(model_max_length);

    let pad_id = config
        .get("pad_token_id")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| Error::Config("config.json pad_token_id missing or invalid".to_owned()))?;
    let pad_token = match tokenizer_config.get("pad_token") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(obj @ serde_json::Value::Object(_)) => added_token_content(obj)?,
        _ => {
            return Err(Error::Config(
                "tokenizer_config.json pad_token missing".to_owned(),
            ));
        }
    };

    let mut tokenizer =
        Tokenizer::from_file(model_dir.join("tokenizer.json")).map_err(tokenizer_err)?;
    tokenizer
        .with_truncation(Some(TruncationParams {
            max_length,
            ..TruncationParams::default()
        }))
        .map_err(tokenizer_err)?;
    tokenizer.with_padding(Some(PaddingParams {
        strategy: PaddingStrategy::Fixed(max_length),
        direction: PaddingDirection::Right,
        pad_id,
        pad_token,
        ..PaddingParams::default()
    }));

    let entries = tokens_map
        .as_object()
        .ok_or_else(|| Error::Config("special_tokens_map.json must be an object".to_owned()))?;
    for token in entries.values() {
        match token {
            serde_json::Value::String(s) => {
                tokenizer.add_special_tokens(&[AddedToken::from(s.clone(), true)]);
            }
            obj @ serde_json::Value::Object(_) => {
                tokenizer.add_special_tokens(&[added_token(obj)?]);
            }
            _ => {}
        }
    }
    Ok((tokenizer, max_length))
}

fn added_token_content(obj: &serde_json::Value) -> Result<String, Error> {
    obj.get("content")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Error::Config("added token object missing content".to_owned()))
}

/// `new AddedToken(content, true, {singleWord, leftStrip, rightStrip, normalized})`.
fn added_token(obj: &serde_json::Value) -> Result<AddedToken, Error> {
    let flag = |key: &str| {
        obj.get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    Ok(AddedToken::from(added_token_content(obj)?, true)
        .single_word(flag("single_word"))
        .lstrip(flag("lstrip"))
        .rstrip(flag("rstrip"))
        .normalized(flag("normalized")))
}

/// Dense BGE embedder: tokenizer + ONNX session.
pub struct LocalBge {
    tokenizer: Tokenizer,
    session: Session,
    max_length: usize,
}

impl LocalBge {
    /// Load the model from `model_dir` (which holds `model_optimized.onnx`, `tokenizer.json`,
    /// `tokenizer_config.json`, `config.json`, `special_tokens_map.json`) using the ONNX Runtime
    /// shared library at `ort_dylib`.
    pub fn load(model_dir: &Path, ort_dylib: &Path) -> Result<Self, Error> {
        init_ort(ort_dylib)?;
        let (tokenizer, max_length) = load_tokenizer(model_dir)?;
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .commit_from_file(model_dir.join("model_optimized.onnx"))?;
        Ok(Self {
            tokenizer,
            session,
            max_length,
        })
    }

    /// Embed `texts` in order. Mirrors `FlagEmbedding.embed` (no task prefix).
    pub fn embed<S: AsRef<str>>(&self, texts: &[S]) -> Result<Vec<Vec<f64>>, Error> {
        let mut out = Vec::with_capacity(texts.len());
        for batch in texts.chunks(DEFAULT_BATCH_SIZE) {
            out.extend(self.embed_batch(batch)?);
        }
        Ok(out)
    }

    fn embed_batch<S: AsRef<str>>(&self, batch: &[S]) -> Result<Vec<Vec<f64>>, Error> {
        let batch_size = batch.len();
        let seq = self.max_length;
        let mut ids = Vec::with_capacity(batch_size * seq);
        let mut mask = Vec::with_capacity(batch_size * seq);
        let mut type_ids = Vec::with_capacity(batch_size * seq);
        for text in batch {
            let encoding = self
                .tokenizer
                .encode(text.as_ref(), true)
                .map_err(tokenizer_err)?;
            ids.extend(encoding.get_ids().iter().map(|&v| i64::from(v)));
            mask.extend(encoding.get_attention_mask().iter().map(|&v| i64::from(v)));
            type_ids.extend(encoding.get_type_ids().iter().map(|&v| i64::from(v)));
        }

        let outputs = self.session.run(ort::inputs![
            "input_ids" => Tensor::from_array(([batch_size, seq], ids))?,
            "attention_mask" => Tensor::from_array(([batch_size, seq], mask))?,
            "token_type_ids" => Tensor::from_array(([batch_size, seq], type_ids))?,
        ]?)?;
        let (shape, data) = outputs["last_hidden_state"].try_extract_raw_tensor::<f32>()?;
        let hidden = match shape {
            [b, s, h] if *b == batch_size as i64 && *s == seq as i64 && *h > 0 => *h as usize,
            _ => {
                return Err(Error::OutputShape {
                    name: "last_hidden_state",
                    batch: batch_size,
                    seq,
                    shape: shape.to_vec(),
                });
            }
        };

        // `getEmbeddings` without masks for bge: the CLS token (position 0) of each row.
        (0..batch_size)
            .map(|row| {
                let start = row * seq * hidden;
                let cls = data.get(start..start + hidden).ok_or(Error::NonFinite)?;
                let values: Vec<f64> = cls.iter().map(|&v| f64::from(v)).collect();
                normalize(&values)
            })
            .collect()
    }
}

/// L2-normalise exactly as the original `normalize`: f64 sum of squares, sqrt, divide by
/// `max(norm, 1e-12)`; any non-finite input is an error.
pub fn normalize(v: &[f64]) -> Result<Vec<f64>, Error> {
    if v.iter().any(|x| !x.is_finite()) {
        return Err(Error::NonFinite);
    }
    let sum_sq = v.iter().fold(0.0_f64, |acc, x| acc + x * x);
    let norm = sum_sq.sqrt().max(NORM_EPSILON);
    Ok(v.iter().map(|x| x / norm).collect())
}
