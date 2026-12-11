//! Port of the `tokenx` (v8) heuristic estimator Mastra stores as `tokenEstimate`.
//!
//! The JavaScript walks `text.split(/(\s+|punct+)/)`, so whitespace runs and
//! punctuation runs are segments of their own. Each segment is scored in the
//! same order as `estimateSegmentTokens`.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Punctuation,
    Text,
}

const PUNCTUATION: &str = ".,!?;(){}[]<>:/\\|@#$%^&*+=`~_\"-";

/// JavaScript `\s` (`[\t\n\v\f\r \u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ufeff]`).
fn is_js_space(c: char) -> bool {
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

fn class_of(c: char) -> Class {
    if is_js_space(c) {
        Class::Space
    } else if PUNCTUATION.contains(c) {
        Class::Punctuation
    } else {
        Class::Text
    }
}

/// Estimated token count for `text`, matching `estimateTokenCount` from `tokenx`.
pub(super) fn estimate_token_count(text: &str) -> u64 {
    let mut total = 0;
    let mut run: Option<(Class, usize)> = None;
    for (index, c) in text.char_indices() {
        let class = class_of(c);
        match run {
            Some((current, _)) if current == class => {}
            Some((current, start)) => {
                total += segment_tokens(&text[start..index], current);
                run = Some((class, index));
            }
            None => run = Some((class, index)),
        }
    }
    if let Some((class, start)) = run {
        total += segment_tokens(&text[start..], class);
    }
    total
}

fn segment_tokens(segment: &str, class: Class) -> u64 {
    if class == Class::Space {
        return u64::from(has_structured_newline(segment));
    }
    if let Some(chars_per_token) = language_chars_per_token(segment) {
        let characters = segment.chars().count() as f64;
        return (characters / chars_per_token).ceil() as u64;
    }
    if segment.chars().any(is_cjk) {
        return estimate_cjk(segment);
    }
    let units = segment.encode_utf16().count() as u64;
    if !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return units.div_ceil(3);
    }
    if units <= 3 {
        return 1;
    }
    if class == Class::Punctuation {
        return units.div_ceil(2);
    }
    units.div_ceil(6)
}

/// Whitespace counts a token only when it carries structure: a newline followed by more whitespace.
fn has_structured_newline(segment: &str) -> bool {
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' && chars.peek().is_some_and(|next| is_js_space(*next)) {
            return true;
        }
    }
    false
}

fn lowered(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// The first language configuration (in tokenx's order) with a character in the segment.
fn language_chars_per_token(segment: &str) -> Option<f64> {
    let any_of = |set: &str| segment.chars().any(|c| set.contains(lowered(c)));
    if any_of("äöüßẞ") {
        return Some(2.6);
    }
    if any_of("éèêëàâîïôûùüÿçœæáíóúñ") {
        return Some(3.0);
    }
    if any_of("ąćęłńóśźżěščřžýůúďťň") {
        return Some(2.5);
    }
    if segment
        .chars()
        .any(|c| matches!(lowered(c), '\u{0430}'..='\u{044F}' | '\u{0451}'))
    {
        return Some(4.0);
    }
    if segment
        .chars()
        .any(|c| matches!(lowered(c), '\u{03AC}'..='\u{03CE}'))
    {
        return Some(2.75);
    }
    None
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x3000..=0x30FF
            | 0xFF00..=0xFFEF
            | 0x2E80..=0x2EFF
            | 0x31C0..=0x31EF
            | 0x3200..=0x32FF
            | 0x3300..=0x33FF
            | 0xAC00..=0xD7AF
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
            | 0xA960..=0xA97F
            | 0xD7B0..=0xD7FF
    )
}

fn estimate_cjk(segment: &str) -> u64 {
    let total = segment.chars().count() as u64;
    let kana = segment
        .chars()
        .filter(|c| matches!(*c as u32, 0x3040..=0x30FF))
        .count() as u64;
    (total - kana) + ((kana as f64) / 1.35).ceil() as u64
}
