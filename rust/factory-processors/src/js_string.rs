pub fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_ws)
}

pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_ws)
}

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn canonicalize_ignore_case(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(mapped), None) if (c as u32) < 128 || (mapped as u32) >= 128 => mapped,
        _ => c,
    }
}
