use std::fs::File;
use std::io::Read;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::tensor::TensorElementType;
use ort::value::{Tensor, ValueType};
use sha2::{Digest, Sha256};
use tokenizers::{
    AddedToken, PaddingDirection, PaddingParams, PaddingStrategy, PostProcessor, Tokenizer,
    TruncationParams,
};

const DEFAULT_MAX_LENGTH: usize = 512;
const NORM_EPSILON: f64 = 1e-12;
const LAST_HIDDEN_STATE: &str = "last_hidden_state";
const INPUT_NAMES: [&str; 3] = ["input_ids", "attention_mask", "token_type_ids"];
const MAX_MODEL_BYTES: usize = 512 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_ONNX_DEPTH: usize = 64;
const IDENTITY_DOMAIN: &[u8] = b"scarlett:local-bge:cls-l2:v1\0";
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
    #[error("artifact {path} must be a regular file of at most {limit} bytes")]
    ArtifactSize { path: String, limit: usize },
    #[error("invalid ONNX model protobuf or excessive message nesting")]
    InvalidOnnx,
    #[error("local embeddings require a self-contained ONNX model without external tensor data")]
    ExternalTensorData,
    #[error(
        "expected i64 ONNX inputs input_ids, attention_mask and token_type_ids, all shaped [batch, sequence]"
    )]
    InputMetadata,
    #[error(
        "expected f32 model output \"last_hidden_state\" shaped [batch, sequence, fixed positive hidden size]"
    )]
    OutputMetadata,
    #[error("config.json hidden_size disagrees with the ONNX output dimension {dimension}")]
    ConfigDimension { dimension: NonZeroU32 },
    #[error("model output \"last_hidden_state\" is missing")]
    MissingOutput,
    #[error(
        "model output \"last_hidden_state\" has dimension {actual}; the loaded embedding dimension is {expected}"
    )]
    OutputDimension { expected: NonZeroU32, actual: i64 },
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

static ORT_INIT: OnceLock<Result<PathBuf, String>> = OnceLock::new();

fn init_ort(dylib: &Path) -> Result<(), Error> {
    let canonical = dylib
        .canonicalize()
        .ok()
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            Error::OrtInit(format!(
                "ONNX Runtime library not found at {}",
                dylib.display()
            ))
        })?;
    let path = canonical.to_str().ok_or_else(|| {
        Error::OrtInit(format!(
            "invalid ONNX Runtime library path: {}",
            canonical.display()
        ))
    })?;
    let initialized = ORT_INIT.get_or_init(|| {
        std::panic::catch_unwind(|| {
            ort::init_from(path)
                .commit()
                .map(|_| canonical.clone())
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|payload| Err(panic_message(payload.as_ref())))
    });
    match initialized {
        Ok(loaded) if loaded == &canonical => Ok(()),
        Ok(_) => Err(Error::OrtInit(
            "a different ONNX Runtime library is already initialized".to_owned(),
        )),
        Err(message) => Err(Error::OrtInit(message.clone())),
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "panic while loading the library".to_owned())
}

struct Artifacts<'a> {
    directory: &'a Path,
    identity: Sha256,
}

impl<'a> Artifacts<'a> {
    fn new(directory: &'a Path) -> Self {
        Self {
            directory,
            identity: Sha256::new_with_prefix(IDENTITY_DOMAIN),
        }
    }

    fn read(&mut self, name: &'static str, limit: usize) -> Result<Vec<u8>, Error> {
        let path = self.directory.join(name);
        let bytes = read_artifact(&path, limit)?;
        self.identity.update(name.as_bytes());
        self.identity.update([0]);
        self.identity.update(Sha256::digest(&bytes));
        Ok(bytes)
    }

    fn json(&mut self, name: &'static str) -> Result<serde_json::Value, Error> {
        serde_json::from_slice(&self.read(name, MAX_JSON_BYTES)?).map_err(|source| Error::Json {
            path: self.directory.join(name).display().to_string(),
            source,
        })
    }

    fn digest(self) -> [u8; 32] {
        self.identity.finalize().into()
    }
}

fn read_artifact(path: &Path, limit: usize) -> Result<Vec<u8>, Error> {
    let io_error = |source| Error::Io {
        path: path.display().to_string(),
        source,
    };
    let size_error = || Error::ArtifactSize {
        path: path.display().to_string(),
        limit,
    };
    if !std::fs::metadata(path).map_err(io_error)?.is_file() {
        return Err(size_error());
    }
    let file = File::open(path).map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    let size = usize::try_from(metadata.len()).map_err(|_| size_error())?;
    if !metadata.is_file() || size > limit {
        return Err(size_error());
    }
    let mut bytes = Vec::with_capacity(size);
    let cap = u64::try_from(limit)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(size_error)?;
    file.take(cap).read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.len() > limit {
        return Err(size_error());
    }
    Ok(bytes)
}

fn tokenizer_err<E: std::fmt::Display>(e: E) -> Error {
    Error::Tokenizer(e.to_string())
}

fn load_tokenizer(
    artifacts: &mut Artifacts<'_>,
    config: &serde_json::Value,
) -> Result<(Tokenizer, usize), Error> {
    let tokenizer_config = artifacts.json("tokenizer_config.json")?;
    let tokens_map = artifacts.json("special_tokens_map.json")?;

    let model_max_length = match tokenizer_config.get("model_max_length") {
        None => DEFAULT_MAX_LENGTH,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0)
            .ok_or_else(|| {
                Error::Config("model_max_length must be a positive integer".to_owned())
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

    let mut tokenizer = Tokenizer::from_bytes(artifacts.read("tokenizer.json", MAX_JSON_BYTES)?)
        .map_err(tokenizer_err)?;
    if tokenizer
        .get_post_processor()
        .is_some_and(|processor| processor.added_tokens(false) > max_length)
    {
        return Err(Error::Config(
            "model_max_length is shorter than the tokenizer's special-token prefix and suffix"
                .to_owned(),
        ));
    }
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

fn output_dimension(output_type: &ValueType, max_length: usize) -> Result<NonZeroU32, Error> {
    let ValueType::Tensor {
        ty: TensorElementType::Float32,
        dimensions,
        ..
    } = output_type
    else {
        return Err(Error::OutputMetadata);
    };
    let [batch, sequence, hidden] = dimensions.as_slice() else {
        return Err(Error::OutputMetadata);
    };
    if !supports_query_shape(*batch, *sequence, max_length) {
        return Err(Error::OutputMetadata);
    }
    u32::try_from(*hidden)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or(Error::OutputMetadata)
}

fn supports_query_shape(batch: i64, sequence: i64, max_length: usize) -> bool {
    matches!(batch, -1 | 1) && (sequence == -1 || usize::try_from(sequence) == Ok(max_length))
}

fn batch_limit(session: &Session, output: &ValueType, max_length: usize) -> Result<usize, Error> {
    let mut fixed_batch =
        matches!(output, ValueType::Tensor { dimensions, .. } if dimensions.first() == Some(&1));
    if session.inputs.len() != INPUT_NAMES.len() {
        return Err(Error::InputMetadata);
    }
    for name in INPUT_NAMES {
        let Some(input) = session.inputs.iter().find(|input| input.name == name) else {
            return Err(Error::InputMetadata);
        };
        let ValueType::Tensor {
            ty: TensorElementType::Int64,
            dimensions,
            ..
        } = &input.input_type
        else {
            return Err(Error::InputMetadata);
        };
        let &[batch, sequence] = dimensions.as_slice() else {
            return Err(Error::InputMetadata);
        };
        if !supports_query_shape(batch, sequence, max_length) {
            return Err(Error::InputMetadata);
        }
        fixed_batch |= batch == 1;
    }
    Ok(if fixed_batch { 1 } else { DEFAULT_BATCH_SIZE })
}

pub struct LocalBge {
    tokenizer: Tokenizer,
    session: Session,
    max_length: usize,
    embedding_space_sha256: [u8; 32],
    dimension: NonZeroU32,
    batch_size: usize,
    model_name: Option<String>,
}

impl LocalBge {
    pub fn load(model_dir: &Path, ort_dylib: &Path) -> Result<Self, Error> {
        init_ort(ort_dylib)?;
        let mut artifacts = Artifacts::new(model_dir);
        let config = artifacts.json("config.json")?;
        let (tokenizer, max_length) = load_tokenizer(&mut artifacts, &config)?;
        let model = artifacts.read("model_optimized.onnx", MAX_MODEL_BYTES)?;
        ensure_inline_onnx(&model)?;
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_config_entry("session.load_model_format", "ONNX")?
            .commit_from_memory(&model)?;
        let output = session
            .outputs
            .iter()
            .find(|o| o.name == LAST_HIDDEN_STATE)
            .ok_or(Error::MissingOutput)?;
        let dimension = output_dimension(&output.output_type, max_length)?;
        let batch_size = batch_limit(&session, &output.output_type, max_length)?;
        if let Some(hidden_size) = config.get("hidden_size")
            && hidden_size.as_u64() != Some(u64::from(dimension.get()))
        {
            return Err(Error::ConfigDimension { dimension });
        }
        let model_name = config
            .get("_name_or_path")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        Ok(Self {
            tokenizer,
            session,
            max_length,
            embedding_space_sha256: artifacts.digest(),
            dimension,
            batch_size,
            model_name,
        })
    }

    pub fn embedding_space_sha256(&self) -> [u8; 32] {
        self.embedding_space_sha256
    }

    pub fn dimension(&self) -> NonZeroU32 {
        self.dimension
    }

    pub fn model_name(&self) -> Option<&str> {
        self.model_name.as_deref()
    }

    pub fn embed<S: AsRef<str>>(&self, texts: &[S]) -> Result<Vec<Vec<f64>>, Error> {
        let mut out = Vec::with_capacity(texts.len());
        for batch in texts.chunks(self.batch_size) {
            out.extend(self.embed_batch(batch)?);
        }
        Ok(out)
    }

    fn embed_batch<S: AsRef<str>>(&self, batch: &[S]) -> Result<Vec<Vec<f64>>, Error> {
        let batch_size = batch.len();
        let seq = self.max_length;
        let cells = batch_size
            .checked_mul(seq)
            .filter(|n| *n <= isize::MAX as usize / size_of::<i64>())
            .ok_or_else(|| Error::Config("embedding batch too large".to_owned()))?;
        let mut ids = Vec::with_capacity(cells);
        let mut mask = Vec::with_capacity(cells);
        let mut type_ids = Vec::with_capacity(cells);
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
            INPUT_NAMES[0] => Tensor::from_array(([batch_size, seq], ids))?,
            INPUT_NAMES[1] => Tensor::from_array(([batch_size, seq], mask))?,
            INPUT_NAMES[2] => Tensor::from_array(([batch_size, seq], type_ids))?,
        ]?)?;
        let (shape, data) = outputs
            .get(LAST_HIDDEN_STATE)
            .ok_or(Error::MissingOutput)?
            .try_extract_raw_tensor::<f32>()?;
        let hidden = checked_hidden(shape, batch_size, seq, self.dimension)?;
        let row_width = seq
            .checked_mul(hidden)
            .ok_or_else(|| output_shape(batch_size, seq, shape))?;

        (0..batch_size)
            .map(|row| {
                let start = row
                    .checked_mul(row_width)
                    .ok_or_else(|| output_shape(batch_size, seq, shape))?;
                let cls = data
                    .get(start..)
                    .and_then(|row| row.get(..hidden))
                    .ok_or_else(|| output_shape(batch_size, seq, shape))?;
                let values: Vec<f64> = cls.iter().map(|&v| f64::from(v)).collect();
                normalize(&values)
            })
            .collect()
    }
}

fn output_shape(batch: usize, seq: usize, shape: &[i64]) -> Error {
    Error::OutputShape {
        name: LAST_HIDDEN_STATE,
        batch,
        seq,
        shape: shape.to_vec(),
    }
}

fn checked_hidden(
    shape: &[i64],
    batch: usize,
    seq: usize,
    expected: NonZeroU32,
) -> Result<usize, Error> {
    let &[b, s, hidden] = shape else {
        return Err(output_shape(batch, seq, shape));
    };
    if usize::try_from(b) != Ok(batch) || usize::try_from(s) != Ok(seq) {
        return Err(output_shape(batch, seq, shape));
    }
    if hidden != i64::from(expected.get()) {
        return Err(Error::OutputDimension {
            expected,
            actual: hidden,
        });
    }
    usize::try_from(hidden).map_err(|_| output_shape(batch, seq, shape))
}

#[derive(Clone, Copy)]
enum OnnxMessage {
    Model,
    Graph,
    Node,
    Attribute,
    Tensor,
    SparseTensor,
    Function,
    TrainingInfo,
}

impl OnnxMessage {
    fn child(self, field: u64) -> Option<Self> {
        use OnnxMessage::*;
        match (self, field) {
            (Model, 7) | (Attribute, 6 | 11) | (TrainingInfo, 1 | 2) => Some(Graph),
            (Graph, 1) | (Function, 7) => Some(Node),
            (Node, 5) | (Function, 11) => Some(Attribute),
            (Graph | Attribute, 5) | (Attribute, 10) | (SparseTensor, 1 | 2) => Some(Tensor),
            (Graph, 15) | (Attribute, 22 | 23) => Some(SparseTensor),
            (Model, 20) => Some(TrainingInfo),
            (Model, 25) => Some(Function),
            _ => None,
        }
    }
}

fn ensure_inline_onnx(model: &[u8]) -> Result<(), Error> {
    let mut messages = Vec::with_capacity(MAX_ONNX_DEPTH);
    messages.push((OnnxMessage::Model, model));
    while let Some((message, remaining)) = messages.last_mut() {
        if remaining.is_empty() {
            messages.pop();
            continue;
        }
        let key = protobuf_varint(remaining)?;
        let field = key >> 3;
        if field == 0 || field > (1 << 29) - 1 {
            return Err(Error::InvalidOnnx);
        }
        let value = ProtoValue::read(key & 7, remaining)?;
        if matches!(message, OnnxMessage::Tensor)
            && ((field == 13 && matches!(value, ProtoValue::Bytes(_)))
                || (field == 14 && matches!(value, ProtoValue::Varint(n) if n != 0)))
        {
            return Err(Error::ExternalTensorData);
        }
        if let (Some(child), ProtoValue::Bytes(bytes)) = (message.child(field), value) {
            if messages.len() >= MAX_ONNX_DEPTH {
                return Err(Error::InvalidOnnx);
            }
            messages.push((child, bytes));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ProtoValue<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

impl<'a> ProtoValue<'a> {
    fn read(wire_type: u64, input: &mut &'a [u8]) -> Result<Self, Error> {
        match wire_type {
            0 => protobuf_varint(input).map(Self::Varint),
            1 => protobuf_take(input, 8).map(|_| Self::Fixed),
            2 => {
                let len =
                    usize::try_from(protobuf_varint(input)?).map_err(|_| Error::InvalidOnnx)?;
                protobuf_take(input, len).map(Self::Bytes)
            }
            5 => protobuf_take(input, 4).map(|_| Self::Fixed),
            _ => Err(Error::InvalidOnnx),
        }
    }
}

fn protobuf_take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], Error> {
    let (value, remaining) = input.split_at_checked(len).ok_or(Error::InvalidOnnx)?;
    *input = remaining;
    Ok(value)
}

fn protobuf_varint(input: &mut &[u8]) -> Result<u64, Error> {
    let mut value = 0;
    for shift in (0..=63).step_by(7) {
        let (&byte, remaining) = input.split_first().ok_or(Error::InvalidOnnx)?;
        if shift == 63 && byte > 1 {
            break;
        }
        *input = remaining;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err(Error::InvalidOnnx)
}

pub fn normalize(v: &[f64]) -> Result<Vec<f64>, Error> {
    if v.iter().any(|x| !x.is_finite()) {
        return Err(Error::NonFinite);
    }
    let sum_sq = v.iter().fold(0.0_f64, |acc, x| acc + x * x);
    let norm = sum_sq.sqrt().max(NORM_EPSILON);
    Ok(v.iter().map(|x| x / norm).collect())
}

#[cfg(test)]
mod tests;
