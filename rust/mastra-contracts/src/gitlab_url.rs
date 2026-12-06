use url::{Position, Url};

/// JavaScript `URL.host` includes a non-default port, but never credentials.
pub(super) fn host(url: &Url) -> &str {
    &url[Position::BeforeHost..Position::AfterPort]
}

/// `decodeURIComponent` for already UTF-8 URL components; `+` stays literal.
pub(super) fn decode_uri_component(value: &str) -> Option<String> {
    let Some((prefix, escapes)) = value.split_once('%') else {
        return Some(value.to_owned());
    };
    let mut decoded = Vec::with_capacity(value.len());
    decoded.extend_from_slice(prefix.as_bytes());
    for segment in escapes.split('%') {
        let [high, low, tail @ ..] = segment.as_bytes() else {
            return None;
        };
        decoded.push((hex(*high)? << 4) | hex(*low)?);
        decoded.extend_from_slice(tail);
    }
    String::from_utf8(decoded).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
