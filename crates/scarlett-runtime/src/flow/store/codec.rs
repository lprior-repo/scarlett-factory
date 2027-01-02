use super::types::{MAX_PAYLOAD, Record};
use serde_json::value::RawValue;

const MAGIC: u32 = 0x5642_5343;
const VERSION: u16 = 1;
const HEADER_LEN: usize = 60;
const MAX_RECORDS: usize = 100_000;
const MAX_BODY: usize = MAX_PAYLOAD;
const MAX_TOTAL_BODIES: usize = 64 * 1024 * 1024;
const MAX_RECORD_FRAME: usize = MAX_TOTAL_BODIES + 4 + MAX_RECORDS * (8 + 6);
const MIN_RECORD_FRAME: usize = 8 + 4 + 1;

fn protocol(message: impl Into<String>) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}

fn checked_add_usize(a: usize, b: usize) -> Result<usize, sqlx::Error> {
    a.checked_add(b)
        .ok_or_else(|| protocol("codec length overflow"))
}

fn u32_to_usize(v: u32) -> Result<usize, sqlx::Error> {
    usize::try_from(v).map_err(|_| protocol("codec length overflow"))
}

fn append_length(out: &mut Vec<u8>, length: usize) -> Result<(), sqlx::Error> {
    let value = u32::try_from(length).map_err(|_| protocol("codec length overflow"))?;
    out.extend_from_slice(&value.to_le_bytes());
    Ok(())
}

fn get_u16(bytes: &[u8], at: usize) -> Result<u16, sqlx::Error> {
    bytes
        .get(at..)
        .and_then(|tail| tail.first_chunk())
        .map(|chunk| u16::from_le_bytes(*chunk))
        .ok_or_else(|| protocol("codec truncated u16"))
}

fn get_u32(bytes: &[u8], at: usize) -> Result<u32, sqlx::Error> {
    bytes
        .get(at..)
        .and_then(|tail| tail.first_chunk())
        .map(|chunk| u32::from_le_bytes(*chunk))
        .ok_or_else(|| protocol("codec truncated u32"))
}

fn envelope(payload: &[u8], limit: usize) -> Result<Vec<u8>, sqlx::Error> {
    assert!(limit > 0);
    if payload.len() > limit {
        return Err(protocol("codec payload too large"));
    }
    let mut out = header(payload.len())?;
    out.extend_from_slice(payload);
    seal(out, payload.len())
}

fn header(length: usize) -> Result<Vec<u8>, sqlx::Error> {
    let total = checked_add_usize(HEADER_LEN, length)?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    append_length(&mut out, HEADER_LEN)?;
    append_length(&mut out, length)?;
    assert_eq!(out.len(), 16);
    out.resize(HEADER_LEN, 0);
    Ok(out)
}

fn seal(mut out: Vec<u8>, length: usize) -> Result<Vec<u8>, sqlx::Error> {
    assert_eq!(out.len().checked_sub(HEADER_LEN), Some(length));
    let digest = blake3::hash(
        out.get(HEADER_LEN..)
            .ok_or_else(|| protocol("codec truncated payload"))?,
    );
    out.get_mut(16..48)
        .ok_or_else(|| protocol("codec truncated payload digest"))?
        .copy_from_slice(digest.as_bytes());
    let checksum = blake3::hash(
        out.get(..48)
            .ok_or_else(|| protocol("codec truncated header"))?,
    );
    let checksum_bytes = checksum
        .as_bytes()
        .get(..12)
        .ok_or_else(|| protocol("codec truncated checksum"))?;
    out.get_mut(48..60)
        .ok_or_else(|| protocol("codec truncated checksum"))?
        .copy_from_slice(checksum_bytes);
    Ok(out)
}

fn payload_fits(physical: usize, declared: usize, limit: usize) -> bool {
    assert!(physical >= HEADER_LEN);
    assert!(limit > 0);
    declared <= limit && physical == HEADER_LEN.saturating_add(declared)
}

fn checked_payload<'a>(
    bytes: &'a [u8],
    declared: u32,
    limit: usize,
) -> Result<&'a [u8], sqlx::Error> {
    assert!(bytes.len() >= HEADER_LEN);
    assert!(limit > 0);
    let declared_usize = u32_to_usize(declared)?;
    if !payload_fits(bytes.len(), declared_usize, limit) {
        return Err(if declared_usize > limit {
            protocol("codec declared payload too large")
        } else if bytes.len() < HEADER_LEN.saturating_add(declared_usize) {
            protocol("codec truncated payload")
        } else {
            protocol("codec trailing bytes")
        });
    }
    let payload = bytes
        .get(HEADER_LEN..)
        .ok_or_else(|| protocol("codec truncated payload"))?;
    assert!(payload.len() == declared_usize);
    Ok(payload)
}

fn open_with_limit(bytes: &[u8], limit: usize) -> Result<&[u8], sqlx::Error> {
    assert!(limit > 0);
    if bytes.len() < HEADER_LEN {
        return Err(protocol("codec truncated header"));
    }
    if get_u32(bytes, 0)? != MAGIC || get_u16(bytes, 4)? != VERSION || get_u16(bytes, 6)? != 1 {
        return Err(protocol("codec invalid origin"));
    }
    let header_len = u32_to_usize(get_u32(bytes, 8)?)?;
    if header_len != HEADER_LEN {
        return Err(protocol("codec invalid header length"));
    }
    let declared = get_u32(bytes, 12)?;
    let payload = checked_payload(bytes, declared, limit)?;
    let checksum = blake3::hash(
        bytes
            .get(..48)
            .ok_or_else(|| protocol("codec truncated header"))?,
    );
    let stored_checksum = bytes
        .get(48..60)
        .ok_or_else(|| protocol("codec truncated header"))?;
    let expected_checksum = checksum
        .as_bytes()
        .get(..12)
        .ok_or_else(|| protocol("codec truncated header"))?;
    if stored_checksum != expected_checksum {
        return Err(protocol("codec header integrity failure"));
    }
    let stored_digest = bytes
        .get(16..48)
        .ok_or_else(|| protocol("codec truncated header"))?;
    if stored_digest != blake3::hash(payload).as_bytes().as_slice() {
        return Err(protocol("codec payload integrity failure"));
    }
    Ok(payload)
}

pub fn pack(text: &str) -> Result<Vec<u8>, sqlx::Error> {
    if text.len() > MAX_BODY {
        return Err(protocol("codec text payload too large"));
    }
    serde_json::from_str::<&RawValue>(text).map_err(|_| protocol("codec payload is not JSON"))?;
    envelope(text.as_bytes(), MAX_PAYLOAD)
}

pub fn unpack(bytes: &[u8]) -> Result<String, sqlx::Error> {
    let payload = open_with_limit(bytes, MAX_PAYLOAD)?;
    assert!(payload.len() <= MAX_PAYLOAD);
    let text = std::str::from_utf8(payload).map_err(|_| protocol("codec payload is not UTF-8"))?;
    serde_json::from_str::<&RawValue>(text).map_err(|_| protocol("codec payload is not JSON"))?;
    Ok(text.to_owned())
}

fn validate_record(record: &Record) -> Result<(), sqlx::Error> {
    if !matches!(record.origin.as_str(), "host" | "engine") {
        return Err(protocol("codec invalid record origin"));
    }
    if record.body.len() > MAX_BODY {
        return Err(protocol("codec record body too large"));
    }
    serde_json::from_str::<&RawValue>(&record.body)
        .map_err(|_| protocol("codec record body is not JSON"))?;
    Ok(())
}

fn compute_payload_len(records: &[Record]) -> Result<usize, sqlx::Error> {
    assert!(!records.is_empty());
    assert!(records.len() <= MAX_RECORDS);
    let mut payload_len: usize = 4;
    let mut body_total: usize = 0;
    for record in records {
        validate_record(record)?;
        let origin_len = record.origin.len();
        let body_len = record.body.len();
        body_total = checked_add_usize(body_total, body_len)?;
        if body_total > MAX_TOTAL_BODIES {
            return Err(protocol("codec encoded records too large"));
        }
        payload_len = checked_add_usize(payload_len, 8)?;
        payload_len = checked_add_usize(payload_len, origin_len)?;
        payload_len = checked_add_usize(payload_len, body_len)?;
    }
    assert!(payload_len >= 4);
    if payload_len > MAX_RECORD_FRAME {
        return Err(protocol("codec encoded records too large"));
    }
    Ok(payload_len)
}

pub fn encode(records: &[Record]) -> Result<Vec<u8>, sqlx::Error> {
    if records.is_empty() {
        return Err(protocol("codec record list is empty"));
    }
    if records.len() > MAX_RECORDS {
        return Err(protocol("codec record count too large"));
    }
    let payload_len = compute_payload_len(records)?;
    assert!(payload_len >= 4);
    let mut out = header(payload_len)?;
    append_length(&mut out, records.len())?;
    for record in records {
        append_length(&mut out, record.origin.len())?;
        append_length(&mut out, record.body.len())?;
        out.extend_from_slice(record.origin.as_bytes());
        out.extend_from_slice(record.body.as_bytes());
    }
    seal(out, payload_len)
}

fn decode_one(
    payload: &[u8],
    at: usize,
    records: &mut Vec<Record>,
    body_total: &mut usize,
) -> Result<usize, sqlx::Error> {
    let end = checked_add_usize(at, 8)?;
    let header = payload
        .get(at..end)
        .ok_or_else(|| protocol("codec truncated record lengths"))?;
    assert!(header.len() == 8);
    let origin_len = u32_to_usize(get_u32(header, 0)?)?;
    let body_len = u32_to_usize(get_u32(header, 4)?)?;
    if body_len > MAX_BODY || !matches!(origin_len, 4 | 6) {
        return Err(protocol("codec record length out of bounds"));
    }
    let origin_end = checked_add_usize(end, origin_len)?;
    let body_end = checked_add_usize(origin_end, body_len)?;
    let origin_bytes = payload
        .get(end..origin_end)
        .ok_or_else(|| protocol("codec truncated origin"))?;
    let body_bytes = payload
        .get(origin_end..body_end)
        .ok_or_else(|| protocol("codec truncated body"))?;
    assert!(origin_bytes.len() == origin_len);
    assert!(body_bytes.len() == body_len);
    let origin =
        std::str::from_utf8(origin_bytes).map_err(|_| protocol("codec invalid record origin"))?;
    if !matches!(origin, "host" | "engine") {
        return Err(protocol("codec invalid record origin"));
    }
    let body = std::str::from_utf8(body_bytes).map_err(|_| protocol("codec body is not UTF-8"))?;
    *body_total = checked_add_usize(*body_total, body.len())?;
    if *body_total > MAX_TOTAL_BODIES {
        return Err(protocol("codec record bodies too large"));
    }
    serde_json::from_str::<&RawValue>(body)
        .map_err(|_| protocol("codec record body is not JSON"))?;
    records.push(Record {
        origin: origin.to_owned(),
        body: body.to_owned(),
    });
    Ok(body_end)
}

pub fn decode(bytes: &[u8]) -> Result<Vec<Record>, sqlx::Error> {
    assert!(MAX_RECORD_FRAME > 0);
    let payload = open_with_limit(bytes, MAX_RECORD_FRAME)?;
    if payload.len() < 4 {
        return Err(protocol("codec truncated record count"));
    }
    let count = u32_to_usize(get_u32(payload, 0)?)?;
    if count > MAX_RECORDS {
        return Err(protocol("codec record count too large"));
    }
    let available = payload.len() - 4;
    if count > available / MIN_RECORD_FRAME {
        return Err(protocol("codec record count exceeds payload"));
    }
    if count == 0 {
        return Err(protocol("codec record list is empty"));
    }
    let mut at: usize = 4;
    let mut records: Vec<Record> = Vec::with_capacity(count);
    let mut body_total: usize = 0;
    for _ in 0..count {
        at = decode_one(payload, at, &mut records, &mut body_total)?;
    }
    assert!(at <= payload.len());
    if at != payload.len() {
        return Err(protocol("codec trailing record bytes"));
    }
    Ok(records)
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(4)]
fn kani_codec_lengths() {
    let declared: u32 = kani::any();
    let physical: u8 = kani::any();
    let physical_usize = usize::from(physical);
    let Ok(declared_usize) = usize::try_from(declared) else {
        kani::assert(false, "u32 always fits usize");
        return;
    };
    let valid = payload_fits(HEADER_LEN + physical_usize, declared_usize, MAX_PAYLOAD);
    kani::assert(
        valid == (declared_usize <= MAX_PAYLOAD && physical_usize == declared_usize),
        "checked lengths",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    fn must<T>(r: Result<T, sqlx::Error>) -> T {
        assert!(r.is_ok());
        match r {
            Ok(v) => v,
            Err(_) => panic!("unreachable"),
        }
    }
    #[test]
    fn payload_roundtrip_preserves_bytes() {
        let text = r#"{"x":"é","n":1}"#;
        assert_eq!(unpack(&must(pack(text))).map_err(|_| ()).is_ok(), true);
        assert_eq!(must(unpack(&must(pack(text)))), text);
    }
    #[test]
    fn records_roundtrip() {
        let records = vec![Record {
            origin: "engine".into(),
            body: "{\"ok\":true}".into(),
        }];
        assert_eq!(must(decode(&must(encode(&records)))), records);
    }
    #[test]
    fn one_byte_host_records_roundtrip() {
        let single = vec![Record {
            origin: "host".into(),
            body: "0".into(),
        }];
        assert_eq!(must(decode(&must(encode(&single)))), single);
        let consecutive = vec![
            Record {
                origin: "host".into(),
                body: "0".into(),
            },
            Record {
                origin: "host".into(),
                body: "0".into(),
            },
            Record {
                origin: "host".into(),
                body: "0".into(),
            },
        ];
        assert_eq!(must(decode(&must(encode(&consecutive)))), consecutive);
    }
    #[test]
    fn empty_record_lists_are_rejected() {
        assert!(encode(&[]).is_err());
        let bytes = must(envelope(&0u32.to_le_bytes(), MAX_RECORD_FRAME));
        assert!(decode(&bytes).is_err());
    }
    #[test]
    fn impossible_record_count_is_rejected_before_allocation() {
        let bytes = must(envelope(&1u32.to_le_bytes(), MAX_RECORD_FRAME));
        assert!(decode(&bytes).is_err());
    }
    #[test]
    fn malformed_lengths_and_integrity_fail() {
        let mut bytes = must(pack("{}"));
        assert!(bytes.len() > 16);
        bytes[12..16].copy_from_slice(&(u32::MAX).to_le_bytes());
        assert!(unpack(&bytes).is_err());
        let mut bytes = must(pack("{}"));
        assert!(bytes.len() > 60);
        bytes[60] ^= 1;
        assert!(unpack(&bytes).is_err());
    }
}
