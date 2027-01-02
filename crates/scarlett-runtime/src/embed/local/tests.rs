use super::*;

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

const CONFIG: &str = r#"{"hidden_size":2,"pad_token_id":0}"#;
const TOKENIZER_CONFIG: &str = r#"{"pad_token":"[PAD]","model_max_length":2}"#;
const TOKENIZER: &str = r###"{"version":"1.0","model":{"type":"WordPiece","unk_token":"[UNK]","continuing_subword_prefix":"##","max_input_chars_per_word":100,"vocab":{"[PAD]":0,"[UNK]":1,"test":2}}}"###;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "scarlett-local-bge-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let fixture = Self(path);
        fixture.write("config.json", CONFIG)?;
        fixture.write("tokenizer_config.json", TOKENIZER_CONFIG)?;
        fixture.write("special_tokens_map.json", "{}")?;
        fixture.write("tokenizer.json", TOKENIZER)?;
        fixture.write("model_optimized.onnx", constant_model([3., 4., 8., 0.]))?;
        Ok(fixture)
    }

    fn write(&self, name: &str, data: impl AsRef<[u8]>) -> std::io::Result<()> {
        fs::write(self.0.join(name), data)
    }

    fn load(&self, runtime: &Path) -> Result<LocalBge, Error> {
        LocalBge::load(&self.0, runtime)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn varint(field: u64, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, field << 3);
    put_varint(&mut out, value);
    out
}

fn bytes(field: u64, value: impl AsRef<[u8]>) -> Vec<u8> {
    let value = value.as_ref();
    let mut out = Vec::new();
    put_varint(&mut out, (field << 3) | 2);
    put_varint(&mut out, value.len() as u64);
    out.extend_from_slice(value);
    out
}

fn tensor_info(name: &str, ty: u64, dims: &[u64]) -> Vec<u8> {
    let shape: Vec<u8> = dims
        .iter()
        .flat_map(|&size| bytes(1, varint(1, size)))
        .collect();
    let tensor = [varint(1, ty), bytes(2, shape)].concat();
    [bytes(1, name), bytes(2, bytes(1, tensor))].concat()
}

fn constant_model(values: [f32; 4]) -> Vec<u8> {
    model_with_weights(bytes(9, values.map(f32::to_le_bytes).concat()))
}

fn model_with_weights(weight_data: Vec<u8>) -> Vec<u8> {
    let node = [
        bytes(1, "weights"),
        bytes(2, "last_hidden_state"),
        bytes(4, "Identity"),
    ]
    .concat();
    let weights = [
        bytes(1, [1, 2, 2]),
        varint(2, 1),
        bytes(8, "weights"),
        weight_data,
    ]
    .concat();
    let inputs: Vec<u8> = ["input_ids", "attention_mask", "token_type_ids"]
        .into_iter()
        .flat_map(|name| bytes(11, tensor_info(name, 7, &[1, 2])))
        .collect();
    let graph = [
        bytes(1, node),
        bytes(2, "tiny local fixture"),
        bytes(5, weights),
        inputs,
        bytes(12, tensor_info("last_hidden_state", 1, &[1, 2, 2])),
    ]
    .concat();
    [varint(1, 8), bytes(7, graph), bytes(8, varint(2, 13))].concat()
}

#[test]
fn rejects_sidecars_in_model_graphs_and_tensor_attributes() {
    let external = bytes(13, [bytes(1, "location"), bytes(2, "local.bin")].concat());
    let external_location = varint(14, 1);
    let external_attribute = bytes(5, external_location);
    for graph in [
        bytes(5, &external),
        bytes(15, bytes(1, &external)),
        bytes(1, bytes(5, &external_attribute)),
    ] {
        assert!(matches!(
            ensure_inline_onnx(&bytes(7, graph)),
            Err(Error::ExternalTensorData)
        ));
    }
    let nested_graph = bytes(1, bytes(5, bytes(6, bytes(5, &external))));
    assert!(matches!(
        ensure_inline_onnx(&bytes(7, nested_graph)),
        Err(Error::ExternalTensorData)
    ));
    assert!(ensure_inline_onnx(&constant_model([3., 4., 8., 0.])).is_ok());
    assert!(matches!(
        ensure_inline_onnx(&[0x3a, 0x05, 0x00]),
        Err(Error::InvalidOnnx)
    ));
}

#[test]
fn runtime_output_cannot_override_bound_width() -> TestResult {
    let expected = NonZeroU32::new(2).ok_or("zero fixture dimension")?;
    assert_eq!(checked_hidden(&[1, 2, 2], 1, 2, expected)?, 2);
    assert!(
        matches!(checked_hidden(&[1, 2, 3], 1, 2, expected), Err(Error::OutputDimension { expected: bound, actual: 3 }) if bound == expected)
    );
    let dynamic = ValueType::Tensor {
        ty: TensorElementType::Float32,
        dimensions: vec![-1, 2, -1],
        dimension_symbols: vec![None; 3],
    };
    assert!(matches!(
        output_dimension(&dynamic, 2),
        Err(Error::OutputMetadata)
    ));
    Ok(())
}

#[test]
#[ignore = "requires a local ONNX Runtime library via SCARLETT_EMBED_ORT_DYLIB"]
fn loaded_identity_and_dimension_bind_the_embedding_bytes() -> TestResult {
    let runtime = PathBuf::from(
        std::env::var_os("SCARLETT_EMBED_ORT_DYLIB")
            .ok_or("set SCARLETT_EMBED_ORT_DYLIB to the local runtime library")?,
    );
    let fixture = Fixture::new()?;
    let other = Fixture::new()?;
    let loaded = fixture.load(&runtime)?;
    let original = loaded.embedding_space_sha256();
    assert_eq!(
        original,
        [
            0x71, 0x75, 0xbe, 0xe2, 0x77, 0x67, 0x02, 0xe8, 0xba, 0x6f, 0x38, 0x61, 0xb8, 0x66,
            0xb1, 0xd2, 0x19, 0x45, 0x7c, 0x49, 0x15, 0x16, 0x19, 0x5a, 0x14, 0x92, 0x72, 0xd5,
            0xfc, 0x65, 0x11, 0xd1,
        ]
    );
    assert_eq!(other.load(&runtime)?.embedding_space_sha256(), original);
    assert_eq!(loaded.dimension().get(), 2);
    assert_eq!(loaded.embed(&["test", "test"])?, vec![vec![0.6, 0.8]; 2]);
    fixture.write(
        "local.bin",
        [3.0_f32, 4., 8., 0.].map(f32::to_le_bytes).concat(),
    )?;
    assert_eq!(fixture.load(&runtime)?.embedding_space_sha256(), original);
    for (name, content) in [
        ("config.json", CONFIG),
        ("tokenizer_config.json", TOKENIZER_CONFIG),
        ("special_tokens_map.json", "{}"),
        ("tokenizer.json", TOKENIZER),
    ] {
        fixture.write(name, format!("{content}\n"))?;
        assert_ne!(
            fixture.load(&runtime)?.embedding_space_sha256(),
            original,
            "{name}"
        );
        fixture.write(name, content)?;
    }
    fixture.write("model_optimized.onnx", constant_model([4., 3., 8., 0.]))?;
    let changed = fixture.load(&runtime)?;
    assert_ne!(changed.embedding_space_sha256(), original);
    assert_eq!(changed.dimension().get(), 2);
    assert_eq!(changed.embed(&["test"])?, vec![vec![0.8, 0.6]]);
    assert_eq!(loaded.embedding_space_sha256(), original);
    assert_eq!(loaded.embed(&["test"])?, vec![vec![0.6, 0.8]]);
    fixture.write("config.json", r#"{"pad_token_id":0}"#)?;
    assert_eq!(fixture.load(&runtime)?.dimension().get(), 2);
    fixture.write("config.json", r#"{"hidden_size":3,"pad_token_id":0}"#)?;
    assert!(
        matches!(fixture.load(&runtime), Err(Error::ConfigDimension { dimension }) if dimension.get() == 2)
    );
    fixture.write("config.json", CONFIG)?;
    let location = bytes(13, [bytes(1, "location"), bytes(2, "local.bin")].concat());
    let external = model_with_weights([location, varint(14, 1)].concat());
    fixture.write("model_optimized.onnx", external)?;
    assert!(matches!(
        fixture.load(&runtime),
        Err(Error::ExternalTensorData)
    ));
    fs::remove_file(fixture.0.join("tokenizer.json"))?;
    assert!(
        matches!(fixture.load(&runtime), Err(Error::Io { path, .. }) if path.ends_with("tokenizer.json"))
    );
    Ok(())
}
