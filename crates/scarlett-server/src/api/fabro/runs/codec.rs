use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, TimeZone, Utc};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 26;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RunId(u128);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidRunId;

impl fmt::Display for InvalidRunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid ULID")
    }
}

impl std::error::Error for InvalidRunId {}

fn decode_char(byte: u8) -> Option<u128> {
    let upper = byte.to_ascii_uppercase();
    let index = ALPHABET.iter().position(|candidate| *candidate == upper)?;
    Some(index as u128)
}

impl RunId {
    pub fn from_u128(value: u128) -> Self {
        Self(value)
    }

    pub fn as_u128(self) -> u128 {
        self.0
    }

    pub fn created_at(self) -> DateTime<Utc> {
        let millis = (self.0 >> 80) as i64;
        Utc.timestamp_millis_opt(millis).single().unwrap_or_else(Utc::now)
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut value = self.0;
        let mut out = [b'0'; LENGTH];
        for slot in out.iter_mut().rev() {
            *slot = ALPHABET[(value & 31) as usize];
            value >>= 5;
        }
        let text = std::str::from_utf8(&out).map_err(|_| fmt::Error)?;
        f.write_str(text)
    }
}

impl FromStr for RunId {
    type Err = InvalidRunId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bytes = text.as_bytes();
        if bytes.len() != LENGTH {
            return Err(InvalidRunId);
        }
        let first = decode_char(bytes[0]).ok_or(InvalidRunId)?;
        if first > 7 {
            return Err(InvalidRunId);
        }
        let mut value = 0u128;
        for byte in bytes {
            let digit = decode_char(*byte).ok_or(InvalidRunId)?;
            value = (value << 5) | digit;
        }
        Ok(Self(value))
    }
}
