#![forbid(unsafe_code)]

#[cfg(kani)]
#[path = "../../../src/flow_count.rs"]
mod flow_count;

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(4)]
fn empty_single_and_pair_totals_match_exact_sum() {
    let left: u32 = kani::any();
    let right: u32 = kani::any();
    let sum = u64::from(left) + u64::from(right);
    let expected = if left == 0 || right == 0 {
        None
    } else {
        <u32 as std::convert::TryFrom<u64>>::try_from(sum).ok()
    };

    assert_eq!(flow_count::checked_kind_total([]), Some(0));
    assert_eq!(
        flow_count::checked_kind_total([left]),
        (left != 0).then_some(left)
    );
    assert_eq!(flow_count::checked_kind_total([left, right]), expected);
    kani::cover!(
        sum == u64::from(u32::MAX) && left != 0 && right != 0,
        "exact boundary"
    );
    kani::cover!(sum > u64::from(u32::MAX), "overflowing pair");
    kani::cover!(left == 0 && right != 0, "zero bucket");
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(67)]
fn maximum_length_and_one_past_the_limit() {
    let last: u32 = kani::any();
    let mut within = [1u32; 64];
    within[63] = last;
    let exact = <u32 as std::convert::TryFrom<u64>>::try_from(63 + u64::from(last)).ok();
    assert_eq!(
        flow_count::checked_kind_total(within.iter().copied()),
        if last == 0 { None } else { exact },
    );
    assert_eq!(
        flow_count::checked_kind_total([1u32; 65].iter().copied()),
        None
    );
}
