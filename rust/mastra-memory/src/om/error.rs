//! Errors for observational-memory counting and status. A message the port cannot count exactly
//! is an error rather than an estimate, so a status never reports a count that differs from
//! `@mastra/memory`.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OmError {
    /// A message part whose token count needs the attachment or tool-result estimators, which
    /// are not ported yet.
    UnsupportedPart(String),
    /// A field whose JSON type `@mastra/memory` would count through a path not ported yet.
    UnsupportedValue(&'static str),
    /// A field that is present but not the shape Mastra writes.
    InvalidField(&'static str),
}

impl fmt::Display for OmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPart(kind) => {
                write!(
                    f,
                    "observational memory cannot count message part `{kind}` yet"
                )
            }
            Self::UnsupportedValue(field) => {
                write!(f, "observational memory cannot count `{field}` yet")
            }
            Self::InvalidField(field) => write!(f, "invalid observational memory field `{field}`"),
        }
    }
}

impl std::error::Error for OmError {}
