#![forbid(unsafe_code)]

const _: () = assert!(usize::BITS >= 32);

use core::num::ParseIntError;
use core::str::FromStr;
use serde::{Deserialize, Serialize};

macro_rules! numeric_id {
    ($name:ident) => {
        const _: () = assert!(core::mem::size_of::<$name>() == 4);
        const _: () = assert!(core::mem::align_of::<$name>() == 4);

        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[repr(transparent)]
        pub struct $name(u32);

        impl $name {
            #[must_use]
            pub const fn new(value: u32) -> Self {
                Self(value)
            }

            #[must_use]
            pub const fn get(self) -> u32 {
                self.0
            }

            #[must_use]
            pub const fn as_usize(self) -> usize {
                assert!(core::mem::size_of::<Self>() == 4);
                let [b0, b1, b2, b3] = self.0.to_le_bytes();
                #[cfg(target_pointer_width = "64")]
                {
                    usize::from_le_bytes([b0, b1, b2, b3, 0, 0, 0, 0])
                }
                #[cfg(target_pointer_width = "32")]
                {
                    usize::from_le_bytes([b0, b1, b2, b3])
                }
            }

            #[must_use]
            pub const fn checked_add(self, by: u32) -> Option<Self> {
                match self.0.checked_add(by) {
                    Some(value) => Some(Self(value)),
                    None => None,
                }
            }
        }

        impl FromStr for $name {
            type Err = ParseIntError;

            fn from_str(input: &str) -> Result<Self, Self::Err> {
                input.parse::<u32>().map(Self)
            }
        }
    };
}

numeric_id!(SymbolId);
numeric_id!(BlobId);
numeric_id!(ListId);
numeric_id!(ObjectId);
numeric_id!(NodeId);
numeric_id!(EdgeId);
numeric_id!(ScopeId);
numeric_id!(FiringId);
numeric_id!(SlotId);
numeric_id!(Generation);

impl Generation {
    pub const ZERO: Self = Self(0);
    pub const MIN: Self = Self(0);
    pub const MAX: Self = Self(u32::MAX);

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        self.checked_add(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_distinct_types_with_bounded_arithmetic() {
        let node = NodeId::new(7);
        assert_eq!(node.get(), 7);
        assert_eq!(node.as_usize(), 7);
        assert_eq!(node.checked_add(5), Some(NodeId::new(12)));
        assert_eq!(NodeId::new(u32::MAX).checked_add(1), None);
    }

    #[test]
    fn generation_has_zero_and_checked_successor() {
        assert_eq!(Generation::ZERO.get(), 0);
        assert_eq!(Generation::ZERO.next(), Some(Generation::new(1)));
        assert_eq!(Generation::MAX.next(), None);
    }
}
