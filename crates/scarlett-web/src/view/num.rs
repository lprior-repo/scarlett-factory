pub(super) fn usize_to_f64(value: usize) -> f64 {
    u64_to_f64(u64::try_from(value).map_or(u64::MAX, |wide| wide))
}

pub(super) fn u64_to_f64(value: u64) -> f64 {
    f64::from(u32::try_from(value).map_or(u32::MAX, |narrow| narrow))
}

pub(super) fn floor_to_u32(value: f64) -> u32 {
    if value.is_nan() || value < 1.0 {
        return 0;
    }
    (0..32).rev().fold(0_u32, |acc, bit| {
        let candidate = acc | (1_u32 << bit);
        if f64::from(candidate) <= value {
            candidate
        } else {
            acc
        }
    })
}

pub(super) fn floor_to_usize(value: f64) -> usize {
    usize::try_from(floor_to_u32(value)).map_or(usize::MAX, |wide| wide)
}

pub(super) fn pixels(value: f64) -> i32 {
    i32::try_from(floor_to_u32(value)).map_or(i32::MAX, |narrow| narrow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_handles_edges_without_wrapping() {
        assert_eq!(floor_to_u32(0.0), 0);
        assert_eq!(floor_to_u32(-3.5), 0);
        assert_eq!(floor_to_u32(f64::NAN), 0);
        assert_eq!(floor_to_u32(17.99), 17);
        assert_eq!(floor_to_u32(4.0e9), 4_000_000_000);
        assert_eq!(floor_to_u32(f64::INFINITY), u32::MAX);
        assert_eq!(floor_to_u32(1.0e30), u32::MAX);
    }
}
