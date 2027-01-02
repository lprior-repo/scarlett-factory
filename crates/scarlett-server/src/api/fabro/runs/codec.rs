use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 26;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RunId(u128);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidRunId {
    Length,
    Character,
}

impl fmt::Display for InvalidRunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Length => "invalid length",
            Self::Character => "invalid character",
        })
    }
}

impl std::error::Error for InvalidRunId {}

fn decode_digit(byte: u8) -> Option<u128> {
    let index = ALPHABET.iter().position(|candidate| *candidate == byte)?;
    u128::try_from(index).ok()
}

impl RunId {
    pub const fn from_u128(value: u128) -> Self {
        Self(value)
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }

    pub fn created_at(self) -> Option<Timestamp> {
        let millis = i64::try_from(self.0 >> 80).ok()?;
        Timestamp::from_millisecond(millis).ok()
    }

    pub fn prefix_range(prefix: &str) -> Option<(Self, Self)> {
        let bytes = prefix.as_bytes();
        if bytes.is_empty() || bytes.len() > LENGTH {
            return None;
        }
        if decode_digit(bytes[0])? > 7 {
            return None;
        }
        let mut low = 0u128;
        for byte in bytes {
            low = (low << 5) | decode_digit(*byte)?;
        }
        let mut high = low;
        for _ in bytes.len()..LENGTH {
            low <<= 5;
            high = (high << 5) | 31;
        }
        Some((Self(low), Self(high)))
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
        if text.len() != LENGTH {
            return Err(InvalidRunId::Length);
        }
        Self::prefix_range(&text.to_ascii_uppercase())
            .map(|(id, _)| id)
            .ok_or(InvalidRunId::Character)
    }
}
