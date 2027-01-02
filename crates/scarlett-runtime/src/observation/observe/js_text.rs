pub use crate::memory::js::{is_js_space, js_trim, js_trim_end, js_trim_start, utf16_len};

pub fn js_number_text(value: f64) -> String {
    crate::embed::js_number::js_number_to_string(value)
}

pub fn safe_slice_units(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max_units {
            return match text.get(..index) {
                Some(head) => head,
                None => text,
            };
        }
    }
    text
}

pub(super) fn f64_from_u64(value: u64) -> f64 {
    const SCALE: u64 = 1_u64 << 32;
    let scale = f64::from(65_536_u32) * f64::from(65_536_u32);
    let high = match u32::try_from(value / SCALE) {
        Ok(high) => f64::from(high) * scale,
        Err(_) => 0.0,
    };
    let low = match u32::try_from(value % SCALE) {
        Ok(low) => f64::from(low),
        Err(_) => 0.0,
    };
    high + low
}

pub(super) fn f64_from_i64(value: i64) -> f64 {
    let magnitude = f64_from_u64(value.unsigned_abs());
    match value.is_negative() {
        true => -magnitude,
        false => magnitude,
    }
}

pub(super) fn f64_from_usize(value: usize) -> f64 {
    match u64::try_from(value) {
        Ok(value) => f64_from_u64(value),
        Err(_) => f64_from_u64(u64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_uses_js_whitespace_set() {
        assert_eq!(js_trim("\u{FEFF}title\u{00A0}"), "title");
        assert_eq!(js_trim("\u{0085}title"), "\u{0085}title");
    }

    #[test]
    fn safe_slice_never_splits_a_pair() {
        let text = "a\u{1F600}b";
        assert_eq!(safe_slice_units(text, 2), "a");
        assert_eq!(safe_slice_units(text, 3), "a\u{1F600}");
    }

    #[test]
    fn js_number_text_matches_ecmascript_to_string() {
        assert_eq!(js_number_text(1.5), "1.5");
        assert_eq!(js_number_text(0.1), "0.1");
        assert_eq!(js_number_text(100.0), "100");
        assert_eq!(js_number_text(-0.0), "0");
        assert_eq!(js_number_text(0.000001), "0.000001");
        assert_eq!(js_number_text(1e-7), "1e-7");
        assert_eq!(js_number_text(1e21), "1e+21");
        assert_eq!(js_number_text(1.23e22), "1.23e+22");
        assert_eq!(
            js_number_text(123456789012345680000.0),
            "123456789012345680000"
        );
        assert_eq!(js_number_text(-2.5), "-2.5");
        assert_eq!(js_number_text(f64::NAN), "NaN");
        assert_eq!(js_number_text(f64::NEG_INFINITY), "-Infinity");
    }
}
