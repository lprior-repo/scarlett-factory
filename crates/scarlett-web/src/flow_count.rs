const MAX_KIND_COUNTS: usize = 64;

pub(super) fn checked_kind_total(counts: impl IntoIterator<Item = u32>) -> Option<u32> {
    let mut total = 0u32;
    for (index, count) in counts.into_iter().take(MAX_KIND_COUNTS + 1).enumerate() {
        if index == MAX_KIND_COUNTS || count == 0 {
            return None;
        }
        total = total.checked_add(count)?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_empty_positive_and_exact_limit_totals() {
        assert_eq!(checked_kind_total([]), Some(0));
        assert_eq!(checked_kind_total([2, 3]), Some(5));
        assert_eq!(checked_kind_total([u32::MAX - 1, 1]), Some(u32::MAX));
        assert_eq!(checked_kind_total([1; 64]), Some(64));
    }

    #[test]
    fn rejects_zero_overflow_and_one_past_the_limit() {
        assert_eq!(checked_kind_total([1, 0]), None);
        assert_eq!(checked_kind_total([u32::MAX, 1]), None);
        assert_eq!(checked_kind_total([1; 65]), None);
        assert_eq!(checked_kind_total(core::iter::repeat(1)), None);
    }
}
