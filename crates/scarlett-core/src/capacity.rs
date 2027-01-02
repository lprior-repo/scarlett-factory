pub const SIZE_WEIGHTS: [(&str, i64); 5] = [("XS", 1), ("S", 2), ("M", 3), ("L", 5), ("XL", 8)];

pub fn size_weight(size: &str) -> Option<i64> {
    SIZE_WEIGHTS.iter().find_map(|(name, weight)| (*name == size).then_some(*weight))
}
