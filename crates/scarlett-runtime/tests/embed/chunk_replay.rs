use scarlett_runtime::embed::chunk::{
    chunk_message_text, hash64, message_vector_id, resolve_max_chunk_chars,
};
use serde_json::Value;
#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    fixture_yaml::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/embed/fixtures/chunk.yaml"
    ))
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
fn chunking_obeys_limits_whitespace_and_surrogate_boundaries() {
    assert!(chunk_message_text(&[], 4).is_empty());
    assert_eq!(
        chunk_message_text(
            &[
                b'a' as u16,
                b'b' as u16,
                b'c' as u16,
                b'd' as u16,
                b'e' as u16
            ],
            2
        ),
        vec![
            vec![b'a' as u16, b'b' as u16],
            vec![b'c' as u16, b'd' as u16],
            vec![b'e' as u16]
        ]
    );
    assert_eq!(
        chunk_message_text(
            &[b'a' as u16, 0x09, 0x20, b'b' as u16, 0x0A, b'c' as u16],
            3
        ),
        vec![vec![b'a' as u16, 0x20, b'b' as u16], vec![b'c' as u16]]
    );
    assert_eq!(
        chunk_message_text(
            &[
                0xD83D, 0xDE00, 0xD83D, 0xDE00, 0xD83D, 0xDE00, 0xD83D, 0xDE00, 0xD83D, 0xDE00
            ],
            5
        ),
        vec![
            vec![0xD83D, 0xDE00, 0xD83D, 0xDE00],
            vec![0xD83D, 0xDE00, 0xD83D, 0xDE00],
            vec![0xD83D, 0xDE00],
        ]
    );
}

#[test]
fn zero_limit_returns_no_chunks() {
    assert!(chunk_message_text(&[], 0).is_empty());
    assert!(chunk_message_text(&[b'a' as u16, 0xD83D, 0xDE00], 0).is_empty());
}

#[test]
fn surrogate_pair_over_limit_keeps_whitespace_and_makes_progress() {
    assert_eq!(
        chunk_message_text(&[0xD83D, 0xDE00, 0x20, b'x' as u16], 1),
        vec![vec![0xD83D, 0xDE00], vec![b'x' as u16]]
    );
}

#[test]
fn chunk_boundary_inside_surrogate_pair_is_preserved() {
    assert_eq!(
        chunk_message_text(&[0xD83D, 0xDE00], 1),
        vec![vec![0xD83D, 0xDE00]]
    );
    assert_eq!(
        chunk_message_text(&[b'a' as u16, 0xD83D, 0xDE00, b'b' as u16], 2),
        vec![vec![b'a' as u16], vec![0xD83D, 0xDE00], vec![b'b' as u16]]
    );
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
