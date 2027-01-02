use std::collections::BTreeMap;

pub fn query_pairs(query: &str) -> BTreeMap<String, Vec<String>> {
    let mut output = BTreeMap::<String, Vec<String>>::new();
    if query.is_empty() {
        return output;
    }
    for pair in split_encoded(query, b'&') {
        let mut parts = split_encoded(pair, b'=').into_iter();
        let key = parts.next().unwrap_or_default();
        let value = parts.next().unwrap_or_default();
        output
            .entry(decode_component(key))
            .or_default()
            .push(decode_component(value));
    }
    output
}

fn decode_component(value: &str) -> String {
    percent_encoding::percent_decode_str(&value.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

fn split_encoded(input: &str, separator: u8) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            index += 3;
            continue;
        }
        if bytes[index] == separator {
            parts.push(&input[start..index]);
            start = index + 1;
        }
        index += 1;
    }
    parts.push(&input[start..]);
    parts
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

    #[test]
    fn raw_encoded_history_query_preserves_encoded_separators() {
        // Production feeds the raw, still-encoded query from the router history
        // string, so percent-encoded separators stay inside their component.
        let original = "search=a%2Fb+c&contender=one&contender=two%26three&empty=";
        let pairs = query_pairs(original);
        assert_eq!(first(&pairs, "search"), Some("a/b c"));
        assert_eq!(pairs["contender"], ["one", "two&three"]);
        assert_eq!(first(&pairs, "empty"), Some(""));
        assert_eq!(query_pairs(&build_query(&pairs)), pairs);
    }

    #[test]
    fn pre_decoded_history_query_splits_encoded_separators() {
        // Decoding the whole query first is a double decode: the decoded `&`
        // becomes a real pair separator and the decoded `+` stays a literal plus.
        let router_decoded = percent_encoding::percent_decode_str(
            "search=a%2Fb+c&contender=one&contender=two%26three&empty=",
        )
        .decode_utf8_lossy()
        .into_owned();
        let pairs = query_pairs(&router_decoded);
        assert_eq!(first(&pairs, "search"), Some("a/b+c"));
        assert_eq!(pairs["contender"], ["one", "two"]);
        assert_eq!(pairs["three"], [""]);
        assert_eq!(first(&pairs, "empty"), Some(""));
    }
}
