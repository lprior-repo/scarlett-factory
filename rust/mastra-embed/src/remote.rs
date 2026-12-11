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

fn push_u_escape(out: &mut String, unit: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push_str("\\u");
    for shift in [12, 8, 4, 0] {
        out.push(char::from(HEX[usize::from((unit >> shift) & 0xF)]));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    OpenAiCompatible,
    OpenAi,
}

const fn user_agent(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenAiCompatible => {
            "ai-sdk-openai-compatible/3.0.97 ai-sdk-provider-utils/5.0.86 node.js/24"
        }
        Provider::OpenAi => "ai-sdk-openai/4.0.126 ai-sdk-provider-utils/5.0.86 node.js/24",
    }
}

pub fn request_headers(provider: Provider, api_key: &str) -> [(&'static str, String); 3] {
    [
        ("authorization", format!("Bearer {api_key}")),
        ("content-type", "application/json".to_owned()),
        ("user-agent", user_agent(provider).to_owned()),
    ]
}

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
