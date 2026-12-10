#![forbid(unsafe_code)]

#[cfg(test)]
use serde_json::{Value, json};

pub(super) struct Body {
    pub(super) boundary: String,
    pub(super) bytes: Vec<u8>,
}

fn filename(filetype: &str) -> String {
    format!("audio.{filetype}")
}

#[cfg(test)]
pub(in crate::units) fn parts(model: &str, audio: &[u8], filetype: &str) -> Value {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, audio);
    let sha1 = digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    json!([
        {"name": "model", "value": model},
        {
            "name": "file",
            "filename": filename(filetype),
            "type": "application/octet-stream",
            "length": audio.len(),
            "sha1": sha1
        }
    ])
}

fn boundary_digits() -> String {
    let random = ring::rand::SystemRandom::new();
    let mut entropy = [0u8; 21];
    ring::rand::SecureRandom::fill(&random, &mut entropy).ok();
    entropy
        .iter()
        .map(|byte| char::from(b'0' + byte % 10))
        .collect()
}

pub(super) fn transcription(model: &str, audio: &[u8], filetype: &str) -> Body {
    let boundary = format!("----formdata-undici-{}", boundary_digits());
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
        filename(filetype)
    );
    let tail = format!("\r\n--{boundary}--\r\n");
    let mut bytes = Vec::with_capacity(head.len() + audio.len() + tail.len());
    bytes.extend_from_slice(head.as_bytes());
    bytes.extend_from_slice(audio);
    bytes.extend_from_slice(tail.as_bytes());
    Body { boundary, bytes }
}

fn content_type(filetype: &str) -> &'static str {
    match filetype {
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

pub(super) fn mistral(model: &str, audio: &[u8], filetype: &str) -> Body {
    let boundary = format!("----formdata-undici-{}", boundary_digits());
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.{filetype}\"\r\nContent-Type: {}\r\n\r\n",
        content_type(filetype)
    );
    let tail = format!("\r\n--{boundary}--\r\n");
    let mut bytes = Vec::with_capacity(head.len() + audio.len() + tail.len());
    bytes.extend_from_slice(head.as_bytes());
    bytes.extend_from_slice(audio);
    bytes.extend_from_slice(tail.as_bytes());
    Body { boundary, bytes }
}
