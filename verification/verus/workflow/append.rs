macro_rules! workflow_next_sequence {
    ($last:expr, $candidate:expr, $limit:expr) => {{
        let last = $last;
        let candidate = $candidate;
        let limit = $limit;
        last >= 0 && candidate > 0 && candidate > last && candidate <= limit && candidate - 1 == last
    }};
}
