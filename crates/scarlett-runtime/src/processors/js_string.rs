pub use crate::memory::js::{is_js_space as is_js_ws, js_trim, js_trim_end, utf16_len};

pub fn canonicalize_ignore_case(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(mapped), None) if (c as u32) < 128 || (mapped as u32) >= 128 => mapped,
        _ => c,
    }
}
