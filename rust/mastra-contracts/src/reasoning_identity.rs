//! Stable identity for cached reasoning messages with JSON provider metadata.

use std::collections::BTreeSet;

use serde_json::Value;

/// Hash JavaScript UTF-16 code units, not the UTF-8 bytes of a Rust string.
pub fn hash_identity_value(value: &str) -> String {
    let (h1, h2) = value
        .encode_utf16()
        .fold((0xdead_beefu32, 0x41c6_ce57u32), |(h1, h2), ch| {
            (
                (h1 ^ u32::from(ch)).wrapping_mul(2_654_435_761),
                (h2 ^ u32::from(ch)).wrapping_mul(1_597_334_677),
            )
        });
    let h1 = (h1 ^ (h1 >> 16)).wrapping_mul(2_246_822_507)
        ^ (h2 ^ (h2 >> 13)).wrapping_mul(3_266_489_909);
    let h2 = (h2 ^ (h2 >> 16)).wrapping_mul(2_246_822_507)
        ^ (h1 ^ (h1 >> 13)).wrapping_mul(3_266_489_909);
    base36((u64::from(h2 & 0x1f_ffff) << 32) | u64::from(h1))
}

fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut bytes = [0; 11]; // A 53-bit integer fits in eleven base-36 digits.
    let len = bytes
        .iter_mut()
        .rev()
        .map_while(|digit| {
            if value == 0 {
                return None;
            }
            *digit = DIGITS[(value % 36) as usize];
            value /= 36;
            Some(())
        })
        .count();
    bytes[bytes.len() - len..]
        .iter()
        .copied()
        .map(char::from)
        .collect()
}

fn is_identity_field(field: &str) -> bool {
    matches!(
        field,
        "itemId" | "signature" | "redactedData" | "encryptedContent" | "reasoningEncryptedContent"
    ) || ["Signature", "Digest"].into_iter().any(|suffix| {
        field.strip_suffix(suffix).is_some_and(|prefix| {
            prefix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
    })
}

/// Collect distinct identities from the provider blocks, in key order.
pub fn get_reasoning_identity_keys(sources: &[Value]) -> BTreeSet<String> {
    sources
        .iter()
        .filter_map(Value::as_object)
        .flat_map(serde_json::Map::values)
        .filter_map(Value::as_object)
        .flat_map(serde_json::Map::iter)
        .filter(|(field, _)| is_identity_field(field))
        .filter_map(|(field, value)| {
            let value = value.as_str().filter(|text| !text.is_empty())?;
            Some(format!("{field}:{}", hash_identity_value(value)))
        })
        .collect()
}

pub fn append_reasoning_identity_keys(mut cache_key: String, sources: &[Value]) -> String {
    get_reasoning_identity_keys(sources)
        .into_iter()
        .for_each(|key| {
            cache_key.push('|');
            cache_key.push_str(&key);
        });
    cache_key
}
