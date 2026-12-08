//! Wire format of OpenAI-compatible `/embeddings` calls, byte-for-byte with the
//! original's `doEmbed` (`@ai-sdk/openai-compatible` dist ~1379-1430 and
//! `@ai-sdk/openai` dist ~4424-4460).
//!
//! The body is built by hand because Rig 0.47.1's OpenAI embedding wire omits
//! `encoding_format`, which the original always sends. Only construction and
//! parsing live here; the HTTP call belongs to the caller.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("embedding response is not valid JSON: {0}")]
    InvalidJson(String),
    #[error("embedding response has no data array")]
    MissingData,
    #[error("embedding entry is not an array of numbers")]
    InvalidEmbedding,
}

/// JSON body of a `/embeddings` request, serialized as `JSON.stringify` does. Key
/// order is `model`, `input`, `encoding_format`; the original's `dimensions` and
/// `user` are `undefined` unless configured, and `JSON.stringify` drops them.
/// Inputs are UTF-16: an unpaired surrogate is written as a `\uXXXX` escape, as
/// `JSON.stringify` does, instead of being lost to UTF-8 conversion.
pub fn request_body(model: &str, input: &[&[u16]]) -> String {
    let mut out = String::from("{\"model\":");
    push_json_str(&mut out, model.encode_utf16());
    out.push_str(",\"input\":[");
    for (i, text) in input.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, text.iter().copied());
    }
    out.push_str("],\"encoding_format\":\"float\"}");
    out
}

/// Appends `units` as a quoted JSON string with `JSON.stringify`'s escapes: `"`,
/// `\`, the short escapes `\b \f \n \r \t`, other C0 controls and unpaired
/// surrogates as lowercase `\uXXXX`. Everything else, including U+2028 and DEL,
/// is written as is.
fn push_json_str(out: &mut String, units: impl Iterator<Item = u16>) {
    out.push('"');
    for decoded in char::decode_utf16(units) {
        match decoded {
            Ok(c) => match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c < '\u{20}' => push_u_escape(out, c as u16),
                c => out.push(c),
            },
            Err(lone) => push_u_escape(out, lone.unpaired_surrogate()),
        }
    }
    out.push('"');
}

/// Appends `\uXXXX` with four lowercase hex digits.
fn push_u_escape(out: &mut String, unit: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push_str("\\u");
    for shift in [12, 8, 4, 0] {
        out.push(char::from(HEX[usize::from((unit >> shift) & 0xF)]));
    }
}

/// The two `@ai-sdk` providers whose `doEmbed` the original can reach. Each sends its
/// own package name in the User-Agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// `@ai-sdk/openai-compatible` 3.0.97 (`createOpenAICompatible`).
    OpenAiCompatible,
    /// `@ai-sdk/openai` 4.0.126 (`createOpenAI`).
    OpenAi,
}

/// User-Agent the original sends, pinned from `parity/remote.json`. The runtime segment
/// is `node.js/24`: `getRuntimeEnvironmentUserAgent` (`@ai-sdk/provider-utils` dist
/// index.js:593-595) prefers `navigator.userAgent` when present, and Node 24 reports
/// `Node.js/24`, which the lowercasing in that function turns into `node.js/24`.
const fn user_agent(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenAiCompatible => {
            "ai-sdk-openai-compatible/3.0.97 ai-sdk-provider-utils/5.0.86 node.js/24"
        }
        Provider::OpenAi => "ai-sdk-openai/4.0.126 ai-sdk-provider-utils/5.0.86 node.js/24",
    }
}

/// Headers the original sends with every embedding call, in the order the recorded
/// capture lists them. The HTTP client may add more after these.
pub fn request_headers(provider: Provider, api_key: &str) -> [(&'static str, String); 3] {
    [
        ("authorization", format!("Bearer {api_key}")),
        ("content-type", "application/json".to_owned()),
        ("user-agent", user_agent(provider).to_owned()),
    ]
}

/// `data[].embedding` in response order. The original does `response.data.map(...)`
/// and never sorts by `index`, so the array order is the output order.
pub fn parse_embeddings(body: &str) -> Result<Vec<Vec<f64>>, Error> {
    let value: Value = serde_json::from_str(body).map_err(|e| Error::InvalidJson(e.to_string()))?;
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(Error::MissingData)?;
    data.iter()
        .map(|item| {
            item.get("embedding")
                .and_then(Value::as_array)
                .ok_or(Error::InvalidEmbedding)?
                .iter()
                .map(|n| n.as_f64().ok_or(Error::InvalidEmbedding))
                .collect::<Result<Vec<f64>, Error>>()
        })
        .collect()
}
