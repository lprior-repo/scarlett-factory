use std::collections::BTreeMap;

pub fn query_pairs(query: &str) -> BTreeMap<String, Vec<String>> {
    let mut output = BTreeMap::<String, Vec<String>>::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        output.entry(decode(key)).or_default().push(decode(value));
    }
    output
}

pub fn first<'a>(pairs: &'a BTreeMap<String, Vec<String>>, key: &str) -> Option<&'a str> {
    pairs
        .get(key)
        .and_then(|values| values.first())
        .map(String::as_str)
}

pub fn encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else if byte == b' ' {
            output.push('+');
        } else {
            output.push('%');
            output.push_str(&format!("{byte:02X}"));
        }
    }
    output
}

pub fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                let decoded = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok());
                if let Some(decoded) = decoded {
                    output.push(decoded);
                    index += 3;
                } else {
                    output.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

pub fn build_query(pairs: &BTreeMap<String, Vec<String>>) -> String {
    let mut parts = Vec::new();
    for (key, values) in pairs {
        for value in values {
            parts.push(format!("{}={}", encode(key), encode(value)));
        }
    }
    parts.join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_and_special_query_values_round_trip() {
        let query = "contender=one&contender=two&search=a%2Fb+c&orderBy%5Bfield%5D=createdAt";
        let pairs = query_pairs(query);
        assert_eq!(pairs["contender"], ["one", "two"]);
        assert_eq!(first(&pairs, "search"), Some("a/b c"));
        assert_eq!(first(&pairs, "orderBy[field]"), Some("createdAt"));
        assert_eq!(query_pairs(&build_query(&pairs)), pairs);
    }
}
