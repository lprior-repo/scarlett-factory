#[cfg_attr(
    flux,
    flux_rs::sig(fn(used: usize, additional: usize, limit: usize) -> bool[used + additional <= limit])
)]
pub fn fits_history(used: usize, additional: usize, limit: usize) -> bool {
    used <= limit && additional <= limit - used
}

#[cfg(test)]
mod tests {
    use super::fits_history;

    #[test]
    fn accepts_maximum_limit_without_overflow() {
        assert!(fits_history(usize::MAX, 0, usize::MAX));
        assert!(fits_history(0, usize::MAX, usize::MAX));
    }

    #[test]
    fn rejects_overflowing_sum() {
        assert!(!fits_history(usize::MAX, 1, usize::MAX));
        assert!(!fits_history(usize::MAX, usize::MAX, usize::MAX));
    }
}
