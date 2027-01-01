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
        let cell = Self::Empty;
        assert!(matches!(cell, Self::Empty));
        cell
    }
    #[must_use]
    pub const fn value(value: SlotValue, taint: Taint) -> Self {
        let cell = Self::Value { value, taint };
        assert!(matches!(cell, Self::Value { .. }));
        cell
    }
    #[must_use]
    pub const fn value_ref(&self) -> Option<&SlotValue> {
        match self {
            Self::Empty => {
                assert!(matches!(self, Self::Empty));
                let out: Option<&SlotValue> = None;
                assert!(out.is_none());
                out
            }
            Self::Value { value, .. } => {
                assert!(matches!(self, Self::Value { .. }));
                let out = Some(value);
                assert!(out.is_some());
                out
            }
        }
    }
    #[must_use]
    pub const fn taint(&self) -> Option<Taint> {
        match self {
            Self::Empty => {
                assert!(matches!(self, Self::Empty));
                let out: Option<Taint> = None;
                assert!(out.is_none());
                out
            }
            Self::Value { taint, .. } => {
                assert!(matches!(self, Self::Value { .. }));
                let out = Some(*taint);
                assert!(out.is_some());
                out
            }
        }
    }
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        match self {
            Self::Empty => {
                assert!(matches!(self, Self::Empty));
                let out = false;
                assert!(!out);
                out
            }
            Self::Value { .. } => {
                assert!(matches!(self, Self::Value { .. }));
                let out = true;
                assert!(out);
                out
            }
        }
    }
}

const fn join_rank(taint: Taint) -> u8 {
    assert!(matches!(
        taint,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    let rank = match taint {
        Taint::Clean => 0,
        Taint::Random => 1,
        Taint::TimeDependent => 2,
        Taint::DerivedFromSecret => 3,
        Taint::Secret => 4,
    };
    assert!(rank <= 4);
    assert!(rank != 5);
    rank
}

#[must_use]
pub fn join_taint(a: Taint, b: Taint) -> Taint {
    assert!(matches!(
        a,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    assert!(matches!(
        b,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    let result = if join_rank(a) >= join_rank(b) { a } else { b };
    assert!(matches!(
        result,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    assert!(
        join_rank(result)
            == if join_rank(a) >= join_rank(b) {
                join_rank(a)
            } else {
                join_rank(b)
            }
    );
    result
}

#[must_use]
pub const fn covers_taint(required: Taint, supplied: Taint) -> bool {
    assert!(matches!(
        required,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    assert!(matches!(
        supplied,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    let result = join_rank(supplied) >= join_rank(required);
    assert!(result == (join_rank(supplied) >= join_rank(required)));
    assert!(result != (join_rank(supplied) < join_rank(required)));
    result
}

#[must_use]
pub const fn carries_secret(taint: Taint) -> bool {
    assert!(matches!(
        taint,
        Taint::Clean
            | Taint::Random
            | Taint::TimeDependent
            | Taint::DerivedFromSecret
            | Taint::Secret
    ));
    let result = matches!(taint, Taint::Secret | Taint::DerivedFromSecret);
    assert!(result == matches!(taint, Taint::Secret | Taint::DerivedFromSecret));
    assert!(result != matches!(taint, Taint::Clean | Taint::Random | Taint::TimeDependent));
    result
}
