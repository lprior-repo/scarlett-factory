use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OmError {
    UnsupportedPart(String),
    UnsupportedValue(&'static str),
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
