#![forbid(unsafe_code)]

const EXPONENT_MASK: u64 = 0x7ff0_0000_0000_0000;

const _: () = assert!(EXPONENT_MASK != 0);
const _: () = assert!(EXPONENT_MASK.leading_zeros() == 1);
const _: () = assert!(EXPONENT_MASK.trailing_zeros() == 52);
const _: () = assert!(EXPONENT_MASK >> 52 == 0x7ff);
const _: () = assert!(EXPONENT_MASK.count_ones() == 11);

pub(crate) const fn accepted(bits: u64) -> bool {
    let exponent = bits & EXPONENT_MASK;
    exponent != EXPONENT_MASK
}
