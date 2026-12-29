#![forbid(unsafe_code)]

mod finite;
pub(crate) mod finite_bits;
mod slot;
mod taint;

pub use finite::FiniteF64;
pub use slot::{ConstValue, SlotValue};
pub use taint::{SlotCell, Taint, carries_secret, covers_taint, join_taint};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_finite() {
        assert!(FiniteF64::new(f64::NAN).is_err());
        assert!(FiniteF64::new(f64::INFINITY).is_err());
        assert!(FiniteF64::new(f64::NEG_INFINITY).is_err());
        assert!(FiniteF64::new(-0.0).is_ok());
    }

    #[test]
    fn taint_lattice() {
        assert_eq!(join_taint(Taint::Clean, Taint::Random), Taint::Random);
        assert_eq!(
            join_taint(Taint::Secret, Taint::TimeDependent),
            Taint::Secret
        );
        assert!(carries_secret(Taint::DerivedFromSecret));
        assert!(covers_taint(Taint::Random, Taint::Secret));
        assert!(!covers_taint(Taint::Secret, Taint::DerivedFromSecret));
    }
}
