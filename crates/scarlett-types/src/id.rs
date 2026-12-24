use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

const MAX_LEN: usize = 64;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_lowercase_digits_and_inner_hyphens() {
        assert!(check_id("abc-123").is_ok());
        assert!(check_id("a").is_ok());
        assert!(BeadId::parse("bead-42").is_ok());
    }

    #[test]
    fn rejects_empty() {
        assert!(matches!(check_id(""), Err(IdError::Empty)));
    }

    #[test]
    fn rejects_over_max_len() {
        let long = "a".repeat(65);
        assert!(matches!(check_id(&long), Err(IdError::TooLong { len: 65 })));
        let exact = "a".repeat(64);
        assert!(check_id(&exact).is_ok());
    }

    #[test]
    fn rejects_bad_characters_with_position() {
        assert!(matches!(
            check_id("ab_cd"),
            Err(IdError::BadChar { ch: '_', at: 2 })
        ));
        assert!(matches!(
            check_id("Abc"),
            Err(IdError::BadChar { ch: 'A', at: 0 })
        ));
        assert!(matches!(
            check_id("ab cd"),
            Err(IdError::BadChar { ch: ' ', at: 2 })
        ));
    }

    #[test]
    fn rejects_edge_hyphens() {
        assert!(matches!(check_id("-abc"), Err(IdError::EdgeHyphen)));
        assert!(matches!(check_id("abc-"), Err(IdError::EdgeHyphen)));
        assert!(matches!(check_id("-"), Err(IdError::EdgeHyphen)));
    }

    #[test]
    fn parse_round_trips_via_display_and_from_str() {
        let id = BeadId::parse("task-1").unwrap();
        assert_eq!(id.as_str(), "task-1");
        assert_eq!(id.to_string(), "task-1");
        let reparsed: BeadId = "task-1".parse().unwrap();
        assert_eq!(reparsed, id);
    }

    #[test]
    fn string_conversion_preserves_value() {
        let id = BeadId::parse("x1").unwrap();
        let s: String = id.clone().into();
        assert_eq!(s, "x1");
        assert_eq!(BeadId::try_from(s).unwrap(), id);
    }

    #[test]
    fn serde_round_trip_and_rejection() {
        let id = BeadId::parse("ok-1").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"ok-1\"");
        let back: BeadId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
        assert!(serde_json::from_str::<BeadId>("\"-bad-\"").is_err());
        assert!(serde_json::from_str::<BeadId>("\"\"").is_err());
    }
}
