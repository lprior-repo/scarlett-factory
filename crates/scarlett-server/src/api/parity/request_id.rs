use axum::http::{HeaderMap, HeaderName, HeaderValue};
use uuid::Uuid;

pub(crate) const HEADER: HeaderName = HeaderName::from_static("x-request-id");
const MAX_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RequestId(String);

impl RequestId {
    pub(crate) fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub(crate) fn from_headers(headers: &HeaderMap) -> Self {
        let mut values = headers.get_all(HEADER).iter();
        match (values.next(), values.next()) {
            (Some(value), None) => Self::accept(value).unwrap_or_else(Self::generate),
            _ => Self::generate(),
        }
    }

    pub(crate) fn accept(value: &HeaderValue) -> Option<Self> {
        let text = value.to_str().ok()?;
        safe(text).then(|| Self(text.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn header_value(&self) -> Option<HeaderValue> {
        HeaderValue::from_str(&self.0).ok()
    }
}

fn safe(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_LEN
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            if let Ok(value) = HeaderValue::from_str(value) {
                map.append(HEADER, value);
            }
        }
        map
    }

    #[test]
    fn safe_inbound_id_is_kept() {
        let id = RequestId::from_headers(&headers(&["req-1.a_B"]));
        assert_eq!(id.as_str(), "req-1.a_B");
    }

    #[test]
    fn unsafe_inbound_ids_are_replaced() {
        let long = "a".repeat(MAX_LEN + 1);
        for bad in ["", "has space", "a/b", "x\u{7f}y", "caf\u{e9}", long.as_str()] {
            let id = RequestId::from_headers(&headers(&[bad]));
            assert_ne!(id.as_str(), bad);
            assert!(Uuid::parse_str(id.as_str()).is_ok(), "{bad:?}");
        }
    }

    #[test]
    fn longest_allowed_id_is_kept() {
        let exact = "a".repeat(MAX_LEN);
        assert_eq!(
            RequestId::from_headers(&headers(&[exact.as_str()])).as_str(),
            exact
        );
    }

    #[test]
    fn repeated_headers_are_replaced() {
        let id = RequestId::from_headers(&headers(&["one", "two"]));
        assert!(Uuid::parse_str(id.as_str()).is_ok());
    }

    #[test]
    fn missing_header_generates_distinct_ids() {
        let first = RequestId::from_headers(&HeaderMap::new());
        let second = RequestId::from_headers(&HeaderMap::new());
        assert_ne!(first, second);
    }
}
