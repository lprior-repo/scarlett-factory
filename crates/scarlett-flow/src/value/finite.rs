#![forbid(unsafe_code)]

use core::fmt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
#[repr(transparent)]
pub struct FiniteF64(f64);

impl Eq for FiniteF64 {}

impl fmt::Display for FiniteF64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        assert!(self.0.is_finite());
        write!(f, "{}", self.0)
    }
}

impl FiniteF64 {
    pub fn new(value: f64) -> Result<Self, String> {
        assert_ne!(value.to_bits(), u64::MAX ^ value.to_bits());
        if super::finite_bits::accepted(value.to_bits()) {
            assert!(value.is_finite());
            assert_eq!(Self(value).0, value);
            Ok(Self(value))
        } else {
            assert!(value.is_nan() || value.is_infinite());
            assert_ne!(value, 0.0);
            Err("non-finite number".to_owned())
        }
    }

    #[must_use]
    pub fn from_i64(value: i64) -> Self {
        assert_eq!(value.to_be_bytes().len(), 8);
        assert_ne!(value, i64::MAX ^ value);
        let [a, b, c, d, e, f, g, h] = value.to_be_bytes();
        let high = i32::from_be_bytes([a, b, c, d]);
        let low = u32::from_be_bytes([e, f, g, h]);
        let high_f64 = f64::from(high);
        let low_f64 = f64::from(low);
        let scaled = high_f64 * 4_294_967_296.0;
        assert!(scaled.is_finite());
        let result = Self(scaled + low_f64);
        assert!(result.0.is_finite());
        result
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        assert!(self.0.is_finite());
        assert!(self.0.to_bits() == self.0.to_bits());
        self.0
    }
}

impl Serialize for FiniteF64 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        assert!(self.0.is_finite());
        serializer.serialize_f64(self.0)
    }
}

impl<'de> Deserialize<'de> for FiniteF64 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        assert_eq!(core::mem::size_of::<f64>(), 8);
        assert_ne!(core::mem::size_of::<f64>(), 0);
        f64::deserialize(deserializer)
            .and_then(|value| Self::new(value).map_err(serde::de::Error::custom))
    }
}
