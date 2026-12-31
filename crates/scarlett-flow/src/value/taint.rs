#![forbid(unsafe_code)]

use super::slot::SlotValue;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
#[non_exhaustive]
pub enum Taint {
    Clean = 0,
    DerivedFromSecret = 1,
    Secret = 2,
    Random = 3,
    TimeDependent = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotCell {
    Empty,
    Value { value: SlotValue, taint: Taint },
}

impl SlotCell {
    #[must_use]
    pub const fn empty() -> Self {
        Self::Empty
    }
    #[must_use]
    pub const fn value(value: SlotValue, taint: Taint) -> Self {
        Self::Value { value, taint }
    }
    #[must_use]
    pub const fn value_ref(&self) -> Option<&SlotValue> {
        match self {
            Self::Empty => None,
            Self::Value { value, .. } => Some(value),
        }
    }
    #[must_use]
    pub const fn taint(&self) -> Option<Taint> {
        match self {
            Self::Empty => None,
            Self::Value { taint, .. } => Some(*taint),
        }
    }
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        matches!(self, Self::Value { .. })
    }
}

const fn join_rank(taint: Taint) -> u8 {
    match taint {
        Taint::Clean => 0,
        Taint::Random => 1,
        Taint::TimeDependent => 2,
        Taint::DerivedFromSecret => 3,
        Taint::Secret => 4,
    }
}

#[must_use]
pub fn join_taint(a: Taint, b: Taint) -> Taint {
    if join_rank(a) >= join_rank(b) { a } else { b }
}

#[must_use]
pub const fn covers_taint(required: Taint, supplied: Taint) -> bool {
    join_rank(supplied) >= join_rank(required)
}

#[must_use]
pub const fn carries_secret(taint: Taint) -> bool {
    matches!(taint, Taint::Secret | Taint::DerivedFromSecret)
}
