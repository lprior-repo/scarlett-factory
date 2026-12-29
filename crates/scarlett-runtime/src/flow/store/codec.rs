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
pub(super) const MAX_GRAPH_FRAME: usize = 1_048_576 + HEADER_LEN;

fn protocol(message: impl Into<String>) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}

fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(bytes: &[u8], at: usize) -> Result<u16, sqlx::Error> {
    bytes
        .get(at..at + 2)
        .and_then(|x| x.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| protocol("codec truncated u16"))
}

fn get_u32(bytes: &[u8], at: usize) -> Result<u32, sqlx::Error> {
    bytes
        .get(at..at + 4)
        .and_then(|x| x.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| protocol("codec truncated u32"))
}

fn envelope(payload: &[u8], limit: usize) -> Result<Vec<u8>, sqlx::Error> {
    if payload.len() > limit {
        return Err(protocol("codec payload too large"));
    }
    let len = u32::try_from(payload.len()).map_err(|_| protocol("codec length overflow"))?;
    let total = HEADER_LEN
        .checked_add(payload.len())
        .ok_or_else(|| protocol("codec length overflow"))?;
    let mut out = Vec::with_capacity(total);
    out.resize(HEADER_LEN, 0);
    put_u32(&mut out, 0, MAGIC);
    put_u16(&mut out, 4, VERSION);
    put_u16(&mut out, 6, 1);
    put_u32(&mut out, 8, HEADER_LEN as u32);
    put_u32(&mut out, 12, len);
    let digest = blake3::hash(payload);
    out[16..48].copy_from_slice(digest.as_bytes());
    let checksum = blake3::hash(&out[..48]);
    out[48..60].copy_from_slice(&checksum.as_bytes()[..12]);
    out.extend_from_slice(payload);
    Ok(out)
}

fn payload_fits(physical: usize, declared: usize, limit: usize) -> bool {
    declared <= limit && physical == HEADER_LEN.saturating_add(declared)
}

fn checked_payload<'a>(
    bytes: &'a [u8],
    declared: u32,
    limit: usize,
) -> Result<&'a [u8], sqlx::Error> {
    let declared = declared as usize;
    if !payload_fits(bytes.len(), declared, limit) {
        return Err(if declared > limit {
            protocol("codec declared payload too large")
        } else if bytes.len() < HEADER_LEN.saturating_add(declared) {
            protocol("codec truncated payload")
        } else {
            protocol("codec trailing bytes")
        });
    }
    Ok(&bytes[HEADER_LEN..])
}

fn open_with_limit(bytes: &[u8], limit: usize) -> Result<&[u8], sqlx::Error> {
    if bytes.len() < HEADER_LEN {
        return Err(protocol("codec truncated header"));
    }
    if get_u32(bytes, 0)? != MAGIC || get_u16(bytes, 4)? != VERSION || get_u16(bytes, 6)? != 1 {
        return Err(protocol("codec invalid origin"));
    }
    if get_u32(bytes, 8)? as usize != HEADER_LEN {
        return Err(protocol("codec invalid header length"));
    }
    let declared = get_u32(bytes, 12)?;
    let payload = checked_payload(bytes, declared, limit)?;
    let checksum = blake3::hash(&bytes[..48]);
    if bytes[48..60] != checksum.as_bytes()[..12] {
        return Err(protocol("codec header integrity failure"));
    }
    if bytes[16..48] != *blake3::hash(payload).as_bytes() {
        return Err(protocol("codec payload integrity failure"));
    }
    Ok(payload)
}

fn open(bytes: &[u8]) -> Result<&[u8], sqlx::Error> {
    open_with_limit(bytes, MAX_PAYLOAD)
}

pub fn pack(text: &str) -> Result<Vec<u8>, sqlx::Error> {
    if text.len() > MAX_BODY {
        return Err(protocol("codec text payload too large"));
    }
    serde_json::from_str::<&RawValue>(text).map_err(|_| protocol("codec payload is not JSON"))?;
    envelope(text.as_bytes(), MAX_PAYLOAD)
}

pub(super) fn pack_graph(text: &str) -> Result<Vec<u8>, sqlx::Error> {
    if text.len() > 1_048_576 {
        return Err(protocol("codec graph payload too large"));
    }
    serde_json::from_str::<&RawValue>(text).map_err(|_| protocol("codec payload is not JSON"))?;
    envelope(text.as_bytes(), 1_048_576)
}

pub fn unpack(bytes: &[u8]) -> Result<String, sqlx::Error> {
    let payload = open(bytes)?;
    let text = std::str::from_utf8(payload).map_err(|_| protocol("codec payload is not UTF-8"))?;
    serde_json::from_str::<&RawValue>(text).map_err(|_| protocol("codec payload is not JSON"))?;
    Ok(text.to_owned())
}

pub fn encode(records: &[Record]) -> Result<Vec<u8>, sqlx::Error> {
    if records.is_empty() {
        return Err(protocol("codec record list is empty"));
    }
    if records.len() > MAX_RECORDS {
        return Err(protocol("codec record count too large"));
    }
    let mut payload_len = 4usize;
    let mut body_total = 0usize;
    for record in records {
        if !matches!(record.origin.as_str(), "host" | "engine") {
            return Err(protocol("codec invalid record origin"));
        }
        if record.body.len() > MAX_BODY {
            return Err(protocol("codec record body too large"));
        }
        serde_json::from_str::<&RawValue>(&record.body)
            .map_err(|_| protocol("codec record body is not JSON"))?;
        let origin_len = record.origin.len();
        body_total = body_total
            .checked_add(record.body.len())
            .filter(|x| *x <= MAX_TOTAL_BODIES)
            .ok_or_else(|| protocol("codec encoded records too large"))?;
        payload_len = payload_len
            .checked_add(8)
            .and_then(|x| x.checked_add(origin_len))
            .and_then(|x| x.checked_add(record.body.len()))
            .ok_or_else(|| protocol("codec length overflow"))?;
    }
    if payload_len > MAX_RECORD_FRAME {
        return Err(protocol("codec encoded records too large"));
    }
    let mut out = vec![
        0u8;
        HEADER_LEN
            .checked_add(payload_len)
            .ok_or_else(|| protocol("codec length overflow"))?
    ];
    put_u32(&mut out, 0, MAGIC);
    put_u16(&mut out, 4, VERSION);
    put_u16(&mut out, 6, 1);
    put_u32(&mut out, 8, HEADER_LEN as u32);
    put_u32(&mut out, 12, payload_len as u32);
    let mut at = HEADER_LEN;
    put_u32(&mut out, at, records.len() as u32);
    at += 4;
    for record in records {
        let origin = record.origin.as_bytes();
        let body = record.body.as_bytes();
        put_u32(&mut out, at, origin.len() as u32);
        put_u32(&mut out, at + 4, body.len() as u32);
        at += 8;
        out[at..at + origin.len()].copy_from_slice(origin);
        at += origin.len();
        out[at..at + body.len()].copy_from_slice(body);
        at += body.len();
    }
    let digest = blake3::hash(&out[HEADER_LEN..]);
    out[16..48].copy_from_slice(digest.as_bytes());
    let checksum = blake3::hash(&out[..48]);
    out[48..60].copy_from_slice(&checksum.as_bytes()[..12]);
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Result<Vec<Record>, sqlx::Error> {
    let payload = open_with_limit(bytes, MAX_RECORD_FRAME)?;
    if payload.len() < 4 {
        return Err(protocol("codec truncated record count"));
    }
    let count = get_u32(payload, 0)? as usize;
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
    let mut at = 4usize;
    let mut records = Vec::with_capacity(count);
    let mut body_total = 0usize;
    for _ in 0..count {
        let end = at
            .checked_add(8)
            .ok_or_else(|| protocol("codec length overflow"))?;
        let header = payload
            .get(at..end)
            .ok_or_else(|| protocol("codec truncated record lengths"))?;
        let origin_len = get_u32(header, 0)? as usize;
        let body_len = get_u32(header, 4)? as usize;
        if body_len > MAX_BODY || !matches!(origin_len, 4 | 6) {
            return Err(protocol("codec record length out of bounds"));
        }
        at = end;
        let origin_end = at
            .checked_add(origin_len)
            .ok_or_else(|| protocol("codec length overflow"))?;
        let body_end = origin_end
            .checked_add(body_len)
            .ok_or_else(|| protocol("codec length overflow"))?;
        let origin = payload
            .get(at..origin_end)
            .ok_or_else(|| protocol("codec truncated origin"))?;
        let body = payload
            .get(origin_end..body_end)
            .ok_or_else(|| protocol("codec truncated body"))?;
        let origin =
            std::str::from_utf8(origin).map_err(|_| protocol("codec invalid record origin"))?;
        if !matches!(origin, "host" | "engine") {
            return Err(protocol("codec invalid record origin"));
        }
        let body = std::str::from_utf8(body).map_err(|_| protocol("codec body is not UTF-8"))?;
        body_total = body_total
            .checked_add(body.len())
            .filter(|n| *n <= MAX_TOTAL_BODIES)
            .ok_or_else(|| protocol("codec record bodies too large"))?;
        serde_json::from_str::<&RawValue>(body)
            .map_err(|_| protocol("codec record body is not JSON"))?;
        records.push(Record {
            origin: origin.to_owned(),
            body: body.to_owned(),
        });
        at = body_end;
    }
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
    let valid = payload_fits(
        HEADER_LEN + physical as usize,
        declared as usize,
        MAX_PAYLOAD,
    );
    kani::assert(
        valid == (declared as usize <= MAX_PAYLOAD && physical as usize == declared as usize),
        "checked lengths",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payload_roundtrip_preserves_bytes() {
        let text = r#"{"x":"é","n":1}"#;
        assert_eq!(unpack(&pack(text).unwrap()).unwrap(), text);
    }
    #[test]
    fn records_roundtrip() {
        let records = vec![Record {
            origin: "engine".into(),
            body: "{\"ok\":true}".into(),
        }];
        assert_eq!(decode(&encode(&records).unwrap()).unwrap(), records);
    }
    #[test]
    fn one_byte_host_records_roundtrip() {
        let single = vec![Record {
            origin: "host".into(),
            body: "0".into(),
        }];
        assert_eq!(decode(&encode(&single).unwrap()).unwrap(), single);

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
        assert_eq!(decode(&encode(&consecutive).unwrap()).unwrap(), consecutive);
    }
    #[test]
    fn empty_record_lists_are_rejected() {
        assert!(encode(&[]).is_err());
        let bytes = envelope(&0u32.to_le_bytes(), MAX_RECORD_FRAME).unwrap();
        assert!(decode(&bytes).is_err());
    }
    #[test]
    fn impossible_record_count_is_rejected_before_allocation() {
        let bytes = envelope(&1u32.to_le_bytes(), MAX_RECORD_FRAME).unwrap();
        assert!(decode(&bytes).is_err());
    }
    #[test]
    fn malformed_lengths_and_integrity_fail() {
        let mut bytes = pack("{}").unwrap();
        bytes[12..16].copy_from_slice(&(u32::MAX).to_le_bytes());
        assert!(unpack(&bytes).is_err());
        let mut bytes = pack("{}").unwrap();
        bytes[60] ^= 1;
        assert!(unpack(&bytes).is_err());
    }
}
