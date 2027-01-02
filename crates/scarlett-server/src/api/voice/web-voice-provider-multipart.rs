#![forbid(unsafe_code)]

pub(super) struct Body {
    pub(super) boundary: String,
    pub(super) bytes: Vec<u8>,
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

fn encode(
    model: &str,
    audio: &[u8],
    filetype: &str,
    content_type: &str,
    options: Option<&serde_json::Value>,
) -> Body {
    use std::fmt::Write;
    let boundary = format!("----formdata-undici-{}", boundary_digits());
    let mut head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n"
    );
    if let Some(options) = options {
        for field in ["language", "prompt", "temperature"] {
            let value = &options[field];
            if value.is_string() || value.is_number() {
                let _ = write!(
                    head,
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n"
                );
                if let Some(text) = value.as_str() {
                    head.push_str(text);
                } else {
                    let _ = write!(head, "{value}");
                }
                head.push_str("\r\n");
            }
        }
    }
    let _ = write!(
        head,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.{filetype}\"\r\nContent-Type: {content_type}\r\n\r\n"
    );
    let tail = format!("\r\n--{boundary}--\r\n");
    let mut bytes = Vec::with_capacity(head.len() + audio.len() + tail.len());
    bytes.extend_from_slice(head.as_bytes());
    bytes.extend_from_slice(audio);
    bytes.extend_from_slice(tail.as_bytes());
    Body { boundary, bytes }
}

pub(super) fn transcription(
    model: &str,
    audio: &[u8],
    filetype: &str,
    options: Option<&serde_json::Value>,
) -> Body {
    encode(model, audio, filetype, "application/octet-stream", options)
}

pub(super) fn mistral(model: &str, audio: &[u8], filetype: &str) -> Body {
    let content_type = match filetype {
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    };
    encode(model, audio, filetype, content_type, None)
}
