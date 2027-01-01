#![forbid(unsafe_code)]

use super::FiniteF64;
use crate::ids::{BlobId, ListId, ObjectId, SymbolId};
use core::fmt;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SlotValue {
    Null,
    Bool(bool),
    I64(i64),
    F64(FiniteF64),
    Symbol(SymbolId),
    List(ListId),
    Object(ObjectId),
    Blob(BlobId),
}
impl Eq for SlotValue {}

impl fmt::Display for SlotValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        assert!(matches!(
            self,
            Self::Null
                | Self::Bool(_)
                | Self::I64(_)
                | Self::F64(_)
                | Self::Symbol(_)
                | Self::List(_)
                | Self::Object(_)
                | Self::Blob(_)
        ));
        assert!(
            matches!(self, Self::Null)
                || matches!(self, Self::Bool(_))
                || matches!(self, Self::I64(_))
                || matches!(self, Self::F64(_))
                || matches!(self, Self::Symbol(_))
                || matches!(self, Self::List(_))
                || matches!(self, Self::Object(_))
                || matches!(self, Self::Blob(_))
        );
        match self {
            Self::Null => write!(f, "null"),
            Self::Bool(v) => write!(f, "{v}"),
            Self::I64(v) => write!(f, "{v}"),
            Self::F64(v) => write!(f, "{v}"),
            Self::Symbol(id) => write!(f, "symbol:{}", id.get()),
            Self::List(id) => write!(f, "list:{}", id.get()),
            Self::Object(id) => write!(f, "object:{}", id.get()),
            Self::Blob(id) => write!(f, "blob:{}", id.get()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ConstValue {
    Null,
    Bool(bool),
    I64(i64),
    F64(FiniteF64),
    Symbol(SymbolId),
}

impl ConstValue {
    pub fn to_slot_value(&self) -> SlotValue {
        assert!(matches!(
            self,
            Self::Null | Self::Bool(_) | Self::I64(_) | Self::F64(_) | Self::Symbol(_)
        ));
        assert!(
            matches!(self, Self::Null)
                || matches!(self, Self::Bool(_))
                || matches!(self, Self::I64(_))
                || matches!(self, Self::F64(_))
                || matches!(self, Self::Symbol(_))
        );
        match self {
            Self::Null => SlotValue::Null,
            Self::Bool(v) => SlotValue::Bool(*v),
            Self::I64(v) => SlotValue::I64(*v),
            Self::F64(v) => SlotValue::F64(*v),
            Self::Symbol(v) => SlotValue::Symbol(*v),
        }
    }
}

impl SlotValue {
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        assert!(matches!(
            self,
            Self::Null
                | Self::Bool(_)
                | Self::I64(_)
                | Self::F64(_)
                | Self::Symbol(_)
                | Self::List(_)
                | Self::Object(_)
                | Self::Blob(_)
        ));
        assert!(
            matches!(self, Self::Null)
                || matches!(self, Self::Bool(_))
                || matches!(self, Self::I64(_))
                || matches!(self, Self::F64(_))
                || matches!(self, Self::Symbol(_))
                || matches!(self, Self::List(_))
                || matches!(self, Self::Object(_))
                || matches!(self, Self::Blob(_))
        );
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::I64(_) | Self::F64(_) => "number",
            Self::Symbol(_) => "symbol",
            Self::List(_) => "list",
            Self::Object(_) => "object",
            Self::Blob(_) => "blob",
        }
    }
    #[must_use]
    pub const fn is_true(&self) -> bool {
        assert!(matches!(
            self,
            Self::Null
                | Self::Bool(_)
                | Self::I64(_)
                | Self::F64(_)
                | Self::Symbol(_)
                | Self::List(_)
                | Self::Object(_)
                | Self::Blob(_)
        ));
        assert!(
            matches!(self, Self::Bool(_))
                || matches!(self, Self::Null)
                || matches!(self, Self::I64(_))
                || matches!(self, Self::F64(_))
                || matches!(self, Self::Symbol(_))
                || matches!(self, Self::List(_))
                || matches!(self, Self::Object(_))
                || matches!(self, Self::Blob(_))
        );
        matches!(self, Self::Bool(true))
    }
}
