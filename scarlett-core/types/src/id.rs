//! Bead ids (SPEC-001).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Longest allowed id, in characters.
const MAX_LEN: usize = 64;

/// Why a string is not a valid id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("id is empty")]
    Empty,
    #[error("id is {len} characters, the limit is 64")]
    TooLong { len: usize },
    #[error("id has the character {ch:?} at position {at}; only a-z, 0-9 and - are allowed")]
    BadChar { ch: char, at: usize },
    #[error("id must not start or end with a hyphen")]
    EdgeHyphen,
}

/// The single place the id rule lives: 1 to 64 characters from `a-z`, `0-9`
/// and `-`, not starting or ending with `-`.
pub fn check_id(s: &str) -> Result<(), IdError> {
    if s.is_empty() {
        return Err(IdError::Empty);
    }
    let len = s.chars().count();
    if len > MAX_LEN {
        return Err(IdError::TooLong { len });
    }
    if s.starts_with('-') || s.ends_with('-') {
        return Err(IdError::EdgeHyphen);
    }
    match s
        .chars()
        .enumerate()
        .find(|(_, ch)| !matches!(ch, 'a'..='z' | '0'..='9' | '-'))
    {
        Some((at, ch)) => Err(IdError::BadChar { ch, at }),
        None => Ok(()),
    }
}

/// A validated bead id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BeadId(String);

impl BeadId {
    pub fn parse(s: &str) -> Result<BeadId, IdError> {
        check_id(s)?;
        Ok(BeadId(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BeadId {
    type Error = IdError;

    fn try_from(s: String) -> Result<Self, IdError> {
        check_id(&s)?;
        Ok(BeadId(s))
    }
}

impl From<BeadId> for String {
    fn from(id: BeadId) -> String {
        id.0
    }
}

impl fmt::Display for BeadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BeadId {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        BeadId::parse(s)
    }
}
