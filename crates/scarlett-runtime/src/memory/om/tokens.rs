use std::sync::LazyLock;

use regex::Regex;

use crate::memory::js::{is_js_space, utf16_len};

const DEFAULT_CHARS_PER_TOKEN: f64 = 6.0;
const SHORT_TOKEN_THRESHOLD: usize = 3;
const KANA_CHARS_PER_TOKEN: f64 = 1.35;

const PUNCTUATION: &[char] = &[
    '.', ',', '!', '?', ';', '(', ')', '{', '}', '[', ']', '<', '>', ':', '/', '\\', '|', '@', '#',
    '$', '%', '^', '&', '*', '+', '=', '`', '~', '_', '"', '-',
];

fn is_punctuation(c: char) -> bool {
    PUNCTUATION.contains(&c)
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{3000}'..='\u{30FF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{2E80}'..='\u{2EFF}'
            | '\u{31C0}'..='\u{31EF}'
            | '\u{3200}'..='\u{32FF}'
            | '\u{3300}'..='\u{33FF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{1100}'..='\u{11FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{D7B0}'..='\u{D7FF}'
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Punctuation,
    Other,
}

fn class_of(c: char) -> Class {
    if is_js_space(c) {
        Class::Space
    } else if is_punctuation(c) {
        Class::Punctuation
    } else {
        Class::Other
    }
}

fn js_canonical(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) if !(u32::from(c) >= 128 && u32::from(u) < 128) => u,
        _ => c,
    }
}

struct LanguageSet {
    canonical: Vec<char>,
    chars_per_token: f64,
}

fn language_set(chars: impl IntoIterator<Item = char>, chars_per_token: f64) -> LanguageSet {
    let mut canonical: Vec<char> = chars.into_iter().map(js_canonical).collect();
    canonical.sort_unstable();
    canonical.dedup();
    LanguageSet {
        canonical,
        chars_per_token,
    }
}

static LANGUAGE_SETS: LazyLock<Vec<LanguageSet>> = LazyLock::new(|| {
    vec![
        language_set(['\u{E4}', '\u{F6}', '\u{FC}', '\u{DF}', '\u{1E9E}'], 2.6),
        language_set(
            [
                '\u{E9}', '\u{E8}', '\u{EA}', '\u{EB}', '\u{E0}', '\u{E2}', '\u{EE}', '\u{EF}',
                '\u{F4}', '\u{FB}', '\u{F9}', '\u{FC}', '\u{FF}', '\u{E7}', '\u{153}', '\u{E6}',
                '\u{E1}', '\u{ED}', '\u{F3}', '\u{FA}', '\u{F1}',
            ],
            3.0,
        ),
        language_set(
            [
                '\u{105}', '\u{107}', '\u{119}', '\u{142}', '\u{144}', '\u{F3}', '\u{15B}',
                '\u{17A}', '\u{17C}', '\u{11B}', '\u{161}', '\u{10D}', '\u{159}', '\u{17E}',
                '\u{FD}', '\u{16F}', '\u{FA}', '\u{10F}', '\u{165}', '\u{148}',
            ],
            2.5,
        ),
        language_set(('\u{430}'..='\u{44F}').chain(['\u{451}']), 4.0),
        language_set('\u{3AC}'..='\u{3CE}', 2.75),
    ]
});

static EMOJI_SEGMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    match Regex::new(r"^\p{Extended_Pictographic}[\p{Extended_Pictographic}\p{Emoji_Component}]*$")
    {
        Ok(regex) => Some(regex),
        Err(_) => None,
    }
});
const EMOJI_CHARS_PER_TOKEN: f64 = 0.75;

fn language_chars_per_token(segment: &str) -> Option<f64> {
    for set in LANGUAGE_SETS.iter() {
        let hit = segment
            .chars()
            .any(|c| set.canonical.binary_search(&js_canonical(c)).is_ok());
        if hit {
            return Some(set.chars_per_token);
        }
    }
    EMOJI_SEGMENT
        .as_ref()
        .is_some_and(|regex| regex.is_match(segment))
        .then_some(EMOJI_CHARS_PER_TOKEN)
}

fn estimate_cjk_tokens(segment: &str) -> u64 {
    let mut kana = 0u64;
    let mut other = 0u64;
    for c in segment.chars() {
        if ('\u{3040}'..='\u{30FF}').contains(&c) {
            kana += 1;
        } else {
            other += 1;
        }
    }
    other + ceil_div(kana as f64, KANA_CHARS_PER_TOKEN)
}

fn ceil_div(numerator: f64, divisor: f64) -> u64 {
    (numerator / divisor).ceil() as u64
}

fn estimate_segment_tokens(segment: &str) -> u64 {
    if segment.chars().all(is_js_space) {
        let mut chars = segment.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\n' && chars.peek().is_some() {
                return 1;
            }
        }
        return 0;
    }
    if let Some(chars_per_token) = language_chars_per_token(segment) {
        return ceil_div(segment.chars().count() as f64, chars_per_token);
    }
    if segment.chars().any(is_cjk) {
        return estimate_cjk_tokens(segment);
    }
    let length = utf16_len(segment);
    if !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit()) {
        return ceil_div(length as f64, 3.0);
    }
    if length <= SHORT_TOKEN_THRESHOLD {
        return 1;
    }
    if segment.chars().any(is_punctuation) {
        return ceil_div(length as f64, 2.0);
    }
    ceil_div(length as f64, DEFAULT_CHARS_PER_TOKEN)
}

pub fn estimate_token_count(text: &str) -> u64 {
    let mut total = 0u64;
    let mut run: Option<(Class, usize)> = None;
    for (index, c) in text.char_indices() {
        let class = class_of(c);
        match run {
            Some((current, _)) if current == class => {}
            Some((_, start)) => {
                let segment = match text.get(start..index) {
                    Some(segment) => segment,
                    None => "",
                };
                total += estimate_segment_tokens(segment);
                run = Some((class, index));
            }
            None => run = Some((class, index)),
        }
    }
    if let Some((_, start)) = run {
        let segment = match text.get(start..) {
            Some(segment) => segment,
            None => "",
        };
        total += estimate_segment_tokens(segment);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::EMOJI_SEGMENT;

    #[test]
    fn emoji_pattern_compiles() {
        let regex = EMOJI_SEGMENT.as_ref().map(|regex| regex.is_match("🙂"));
        assert_eq!(regex, Some(true));
        let regex = EMOJI_SEGMENT.as_ref().map(|regex| regex.is_match("a"));
        assert_eq!(regex, Some(false));
    }
}
