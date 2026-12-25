use std::{
    collections::BTreeMap,
    error::Error,
    hint::black_box,
    io,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use indexmap::IndexMap;
use scarlett_core::{contracts::gitlab_reference, domain::js_text};
use serde_json::{Value, json};

const INPUT_COUNT: usize = 256;
const INDEX_COUNT: usize = 512;
const SAMPLES: usize = 9;
const DEFAULT_ITERATIONS: usize = 16;
const MAX_ITERATIONS: usize = 200;
const SOURCE_PREFIX: &str = "gitlab-project:";

#[derive(Clone)]
struct ReferenceInput {
    host: String,
    canonical_host: &'static str,
    project_id: String,
}

fn reference_inputs() -> Vec<ReferenceInput> {
    let hosts = [
        "gitlab.example.com",
        "code.internal.example",
        "git.example.org",
        "GitLab.Region.Example.",
    ];
    (0..INPUT_COUNT)
        .map(|index| {
            let canonical_host = match index % hosts.len() {
                0 => "gitlab.example.com",
                1 => "code.internal.example",
                2 => "git.example.org",
                _ => "gitlab.region.example",
            };
            ReferenceInput {
                host: hosts[index % hosts.len()].to_owned(),
                canonical_host,
                project_id: format!("group-{}/project-{:04}", index % 23, index),
            }
        })
        .collect()
}

fn expected_payload(input: &ReferenceInput) -> Value {
    json!({
        "version": 2,
        "host": input.canonical_host,
        "projectId": input.project_id,
    })
}

fn baseline_codec(
    inputs: &[ReferenceInput],
    iterations: usize,
) -> Result<(Vec<Value>, u64), Box<dyn Error>> {
    let mut decoded = Vec::with_capacity(inputs.len());
    let mut wire_bytes = 0_u64;
    for _ in 0..iterations {
        decoded.clear();
        for input in inputs {
            let payload = expected_payload(input);
            let encoded_json = serde_json::to_vec(&payload)?;
            let encoded = format!("{SOURCE_PREFIX}{}", URL_SAFE_NO_PAD.encode(encoded_json));
            wire_bytes = wire_bytes
                .checked_add(u64::try_from(encoded.len())?)
                .ok_or("codec size counter overflow")?;
            let payload = encoded
                .strip_prefix(SOURCE_PREFIX)
                .ok_or("baseline source-id prefix is missing")?;
            let raw = URL_SAFE_NO_PAD.decode(payload)?;
            decoded.push(serde_json::from_slice(&raw)?);
        }
    }
    Ok((decoded, wire_bytes))
}

fn owned_js_codec(
    inputs: &[ReferenceInput],
    iterations: usize,
) -> Result<(Vec<js_text::JsValue>, u64), Box<dyn Error>> {
    let mut decoded = Vec::with_capacity(inputs.len());
    let mut wire_bytes = 0_u64;
    for _ in 0..iterations {
        decoded.clear();
        for input in inputs {
            let payload = expected_payload(input);
            let json_bytes = serde_json::to_vec(&payload)?;
            let value = js_text::json_value(&json_bytes)
                .map_err(|_| "owned JSON decoder rejected generated input")?;
            let encoded_json = js_text::json_stringify(&value);
            let encoded = format!("{SOURCE_PREFIX}{}", URL_SAFE_NO_PAD.encode(encoded_json));
            wire_bytes = wire_bytes
                .checked_add(u64::try_from(encoded.len())?)
                .ok_or("codec size counter overflow")?;
            let payload = encoded
                .strip_prefix(SOURCE_PREFIX)
                .ok_or("owned source-id prefix is missing")?;
            let raw = URL_SAFE_NO_PAD.decode(payload)?;
            decoded.push(
                js_text::json_value(&raw)
                    .map_err(|_| "owned JSON decoder rejected its encoded input")?,
            );
        }
    }
    Ok((decoded, wire_bytes))
}

fn product_codec(
    inputs: &[ReferenceInput],
    iterations: usize,
) -> Result<(Vec<Value>, u64), Box<dyn Error>> {
    let mut decoded = Vec::with_capacity(inputs.len());
    let mut wire_bytes = 0_u64;
    for _ in 0..iterations {
        decoded.clear();
        for input in inputs {
            let encoded =
                gitlab_reference::encode_canonical_source_id(&input.host, &input.project_id);
            wire_bytes = wire_bytes
                .checked_add(u64::try_from(encoded.len())?)
                .ok_or("codec size counter overflow")?;
            let source = gitlab_reference::decode_source_id(&encoded)
                .ok_or("product source-id decoder rejected its encoded input")?;
            decoded.push(source.raw_payload);
        }
    }
    Ok((decoded, wire_bytes))
}

fn verify_codec_agreement(
    inputs: &[ReferenceInput],
    iterations: usize,
) -> Result<(), Box<dyn Error>> {
    let (baseline, _) = baseline_codec(inputs, iterations)?;
    let (owned, _) = owned_js_codec(inputs, iterations)?;
    let (product, _) = product_codec(inputs, iterations)?;
    if baseline.len() != inputs.len()
        || owned.len() != inputs.len()
        || product.len() != inputs.len()
    {
        return Err("codec output count does not match the input corpus".into());
    }
    for (((expected, base), owned), actual) in inputs.iter().zip(baseline).zip(owned).zip(product) {
        let payload = expected_payload(expected);
        let expected_json = serde_json::to_vec(&payload)?;
        let base_json = serde_json::to_vec(&base)?;
        let actual_json = serde_json::to_vec(&actual)?;
        let expected_owned = js_text::json_value(&expected_json)
            .map_err(|_| "owned JSON decoder rejected generated input")?;
        if base_json != expected_json || owned != expected_owned || actual_json != expected_json {
            return Err("codec decode agreement failed".into());
        }
    }
    Ok(())
}

fn elapsed_ns(duration: Duration) -> Result<u64, Box<dyn Error>> {
    Ok(u64::try_from(duration.as_nanos())?)
}

fn measure_codec<T, F>(
    inputs: &[ReferenceInput],
    iterations: usize,
    mut operation: F,
) -> Result<(u64, u64), Box<dyn Error>>
where
    F: FnMut(&[ReferenceInput], usize) -> Result<(Vec<T>, u64), Box<dyn Error>>,
{
    let started = Instant::now();
    let (decoded, wire_bytes) = operation(inputs, iterations)?;
    let elapsed = elapsed_ns(started.elapsed())?;
    black_box(&decoded);
    Ok((elapsed, wire_bytes))
}

fn index_entries() -> Vec<(String, String)> {
    (0..INDEX_COUNT)
        .map(|index| {
            (
                format!("provider/{:03}/model/{:04}", index % 37, index),
                format!(
                    "{{\"provider\":\"provider-{:03}\",\"model\":\"model-{:04}\",\"context\":{},\"streaming\":{}}}",
                    index % 37,
                    index,
                    32_768 + (index % 96) * 1_024,
                    index % 5 != 0,
                ),
            )
        })
        .collect()
}

fn build_indexmap(
    entries: &[(String, String)],
    iterations: usize,
) -> Result<IndexMap<String, String>, Box<dyn Error>> {
    let mut latest = None;
    for _ in 0..iterations {
        let mut current = IndexMap::with_capacity(entries.len());
        for (key, value) in entries {
            current.insert(key.clone(), value.clone());
        }
        black_box(&current);
        latest = Some(current);
    }
    latest.ok_or_else(|| "index build requires at least one iteration".into())
}

fn build_btreemap(
    entries: &[(String, String)],
    iterations: usize,
) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut latest = None;
    for _ in 0..iterations {
        let mut current = BTreeMap::new();
        for (key, value) in entries {
            current.insert(key.clone(), value.clone());
        }
        black_box(&current);
        latest = Some(current);
    }
    latest.ok_or_else(|| "index build requires at least one iteration".into())
}

fn lookup_indexmap(
    index: &IndexMap<String, String>,
    entries: &[(String, String)],
    iterations: usize,
) -> Result<u64, Box<dyn Error>> {
    let mut checksum = 0_u64;
    for _ in 0..iterations {
        for (key, _) in entries {
            if let Some(value) = index.get(key) {
                checksum = checksum.wrapping_add(u64::try_from(value.len())?);
                black_box(value);
            }
        }
    }
    Ok(black_box(checksum))
}

fn lookup_btreemap(
    index: &BTreeMap<String, String>,
    entries: &[(String, String)],
    iterations: usize,
) -> Result<u64, Box<dyn Error>> {
    let mut checksum = 0_u64;
    for _ in 0..iterations {
        for (key, _) in entries {
            if let Some(value) = index.get(key) {
                checksum = checksum.wrapping_add(u64::try_from(value.len())?);
                black_box(value);
            }
        }
    }
    Ok(black_box(checksum))
}

fn serialized_index_bytes<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Result<u64, Box<dyn Error>> {
    let mut bytes = Vec::new();
    let mut serializer = serde_json::Serializer::new(&mut bytes);
    let mut map = serde::Serializer::serialize_map(&mut serializer, None)?;
    for (key, value) in entries {
        serde::ser::SerializeMap::serialize_entry(&mut map, key, value)?;
    }
    serde::ser::SerializeMap::end(map)?;
    Ok(u64::try_from(bytes.len())?)
}

fn verify_index_agreement(
    entries: &[(String, String)],
    ordered: &IndexMap<String, String>,
    sorted: &BTreeMap<String, String>,
) -> Result<(), Box<dyn Error>> {
    if ordered.len() != entries.len() || sorted.len() != entries.len() {
        return Err("index cardinality does not match the input corpus".into());
    }
    for (key, expected) in entries {
        if ordered.get(key) != Some(expected) || sorted.get(key) != Some(expected) {
            return Err("index lookup agreement failed".into());
        }
    }
    Ok(())
}

fn timed<T>(
    operation: impl FnOnce() -> Result<T, Box<dyn Error>>,
) -> Result<(T, u64), Box<dyn Error>> {
    let started = Instant::now();
    let result = operation()?;
    Ok((result, elapsed_ns(started.elapsed())?))
}

fn parse_iterations() -> Result<usize, Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let Some(flag) = args.next() else {
        return Ok(DEFAULT_ITERATIONS);
    };
    if flag != "--iterations" {
        return Err("usage: codec_index_trial [--iterations 1..200]".into());
    }
    let raw = args.next().ok_or("missing iteration count")?;
    if args.next().is_some() {
        return Err("usage: codec_index_trial [--iterations 1..200]".into());
    }
    let text = raw.to_str().ok_or("iteration count must be UTF-8")?;
    let iterations = text.parse::<usize>()?;
    if !(1..=MAX_ITERATIONS).contains(&iterations) {
        return Err("iteration count must be in 1..=200".into());
    }
    Ok(iterations)
}

fn run() -> Result<Value, Box<dyn Error>> {
    let iterations = parse_iterations()?;
    let inputs = reference_inputs();
    verify_codec_agreement(&inputs, 1)?;

    let mut baseline_ns = Vec::with_capacity(SAMPLES);
    let mut owned_ns = Vec::with_capacity(SAMPLES);
    let mut product_ns = Vec::with_capacity(SAMPLES);
    let mut baseline_bytes = 0_u64;
    let mut owned_bytes = 0_u64;
    let mut product_bytes = 0_u64;
    for sample in 0..SAMPLES {
        if sample % 2 == 0 {
            let (elapsed, bytes) = measure_codec(&inputs, iterations, baseline_codec)?;
            baseline_ns.push(elapsed);
            baseline_bytes = bytes;
            let (elapsed, bytes) = measure_codec(&inputs, iterations, owned_js_codec)?;
            owned_ns.push(elapsed);
            owned_bytes = bytes;
            let (elapsed, bytes) = measure_codec(&inputs, iterations, product_codec)?;
            product_ns.push(elapsed);
            product_bytes = bytes;
        } else {
            let (elapsed, bytes) = measure_codec(&inputs, iterations, product_codec)?;
            product_ns.push(elapsed);
            product_bytes = bytes;
            let (elapsed, bytes) = measure_codec(&inputs, iterations, baseline_codec)?;
            baseline_ns.push(elapsed);
            baseline_bytes = bytes;
            let (elapsed, bytes) = measure_codec(&inputs, iterations, owned_js_codec)?;
            owned_ns.push(elapsed);
            owned_bytes = bytes;
        }
    }

    let entries = index_entries();
    let mut indexmap_build_ns = Vec::with_capacity(SAMPLES);
    let mut btreemap_build_ns = Vec::with_capacity(SAMPLES);
    let mut indexmap_lookup_ns = Vec::with_capacity(SAMPLES);
    let mut btreemap_lookup_ns = Vec::with_capacity(SAMPLES);
    for sample in 0..SAMPLES {
        let (ordered, sorted) = if sample % 2 == 0 {
            let (ordered, elapsed) = timed(|| build_indexmap(&entries, iterations))?;
            indexmap_build_ns.push(elapsed);
            let (sorted, elapsed) = timed(|| build_btreemap(&entries, iterations))?;
            btreemap_build_ns.push(elapsed);
            (ordered, sorted)
        } else {
            let (sorted, elapsed) = timed(|| build_btreemap(&entries, iterations))?;
            btreemap_build_ns.push(elapsed);
            let (ordered, elapsed) = timed(|| build_indexmap(&entries, iterations))?;
            indexmap_build_ns.push(elapsed);
            (ordered, sorted)
        };
        verify_index_agreement(&entries, &ordered, &sorted)?;
        let (indexmap_checksum, indexmap_elapsed) =
            timed(|| lookup_indexmap(&ordered, &entries, iterations))?;
        let (btreemap_checksum, btreemap_elapsed) =
            timed(|| lookup_btreemap(&sorted, &entries, iterations))?;
        if indexmap_checksum != btreemap_checksum {
            return Err("index aggregate lookup agreement failed".into());
        }
        indexmap_lookup_ns.push(indexmap_elapsed);
        btreemap_lookup_ns.push(btreemap_elapsed);
    }
    let ordered = build_indexmap(&entries, 1)?;
    let sorted = build_btreemap(&entries, 1)?;
    verify_index_agreement(&entries, &ordered, &sorted)?;
    let indexmap_serialized_bytes = serialized_index_bytes(ordered.iter())?;
    let btreemap_serialized_bytes = serialized_index_bytes(sorted.iter())?;
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };

    Ok(json!({
        "schema": "scarlett.codec-index-trial.v1",
        "profile": profile,
        "selection": "none; all implementations are measured and reported",
        "iterations_per_sample": iterations,
        "codec": {
            "input_count": inputs.len(),
            "samples": SAMPLES,
            "decode_matches": true,
            "baseline": {
                "implementation": "serde_json compact payload with base64url-no-pad",
                "wire_bytes_per_corpus": baseline_bytes / u64::try_from(iterations)?,
                "sample_ns": baseline_ns,
            },
            "owned_js": {
                "implementation": "scarlett-core owned UTF-16 JavaScript-compatible JSON codec with base64url-no-pad",
                "wire_bytes_per_corpus": owned_bytes / u64::try_from(iterations)?,
                "sample_ns": owned_ns,
            },
            "product": {
                "implementation": "scarlett-core GitLab canonical source-id codec",
                "wire_bytes_per_corpus": product_bytes / u64::try_from(iterations)?,
                "sample_ns": product_ns,
            },
        },
        "index": {
            "entry_count": entries.len(),
            "indexmap_serialized_bytes": indexmap_serialized_bytes,
            "btreemap_serialized_bytes": btreemap_serialized_bytes,
            "samples": SAMPLES,
            "iterations_per_sample": iterations,
            "lookup_matches": true,
            "indexmap": {
                "build_ns": indexmap_build_ns,
                "lookup_ns": indexmap_lookup_ns,
            },
            "btreemap": {
                "build_ns": btreemap_build_ns,
                "lookup_ns": btreemap_lookup_ns,
            },
        },
    }))
}

fn main() -> Result<(), Box<dyn Error>> {
    let report = run()?;
    serde_json::to_writer(io::stdout().lock(), &report)?;
    println!();
    Ok(())
}
