#![forbid(unsafe_code)]

pub(crate) const fn accepted(bits: u64) -> bool {
    let exponent = 0x7ff0_0000_0000_0000u64;
    bits & exponent != exponent
}
