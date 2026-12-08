//! Port of the `tokenx` 1.6.0 estimator bundled into `@mastra/memory`
//! (`dist/src-CHDmfrJu.js:25882-25973`: `PATTERNS`, `DEFAULT_LANGUAGE_CONFIGS`, `walkSegments`,
//! `estimateSegmentTokens`, `estimateCjkTokens`, `estimateTokenCount`).
//!
//! The JS `text.split(/(\s+|P+)/)` keeps the separators, and empty pieces are dropped, so the
//! segments are exactly the maximal runs of one class: JS whitespace, punctuation, or other.
//! Lengths follow JS, so they are counted in UTF-16 code units, and `\s` follows JS's set.

use std::sync::LazyLock;

use regex::Regex;

use crate::js::utf16_len;

const DEFAULT_CHARS_PER_TOKEN: f64 = 6.0;
const SHORT_TOKEN_THRESHOLD: usize = 3;
const KANA_CHARS_PER_TOKEN: f64 = 1.35;

/// The characters of `PATTERNS.punctuation` (`[.,!?;(){}[\]<>:/\\|@#$%^&*+=`~_"-]`).
const PUNCTUATION: &[char] = &[
    '.', ',', '!', '?', ';', '(', ')', '{', '}', '[', ']', '<', '>', ':', '/', '\\', '|', '@', '#',
    '$', '%', '^', '&', '*', '+', '=', '`', '~', '_', '"', '-',
];

/// ECMAScript `\s`: WhiteSpace plus LineTerminator. Rust's `char::is_whitespace` differs (it has
/// U+0085 and lacks U+FEFF), so it cannot be used here.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn is_punctuation(c: char) -> bool {
    PUNCTUATION.contains(&c)
}

/// `PATTERNS.cjk`, which is tested on UTF-16 code units. Every range is in the BMP, so testing
/// code points gives the same answer.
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

/// `String.prototype.toUpperCase` as the non-Unicode regex `i` flag canonicalizes it: a
/// multi-character or ASCII-producing upper case leaves the character unchanged.
fn js_canonical(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) if !((c as u32) >= 128 && (u as u32) < 128) => u,
        _ => c,
    }
}

/// A case-insensitive character set for one language config, canonicalized and sorted so a
/// membership test is a binary search.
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

/// The first five `DEFAULT_LANGUAGE_CONFIGS` entries, in order. The first one whose pattern occurs
/// anywhere in a segment decides its chars-per-token.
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

/// `/^\p{Extended_Pictographic}[\p{Extended_Pictographic}\p{Emoji_Component}]*$/u`, the sixth
/// config. The pattern is a compile-time literal; an invalid one is a programming error and
/// aborts loudly on first use (see `emoji_pattern_compiles`) instead of silently disabling the rule.
static EMOJI_SEGMENT: LazyLock<Regex> = LazyLock::new(|| {
    match Regex::new(r"^\p{Extended_Pictographic}[\p{Extended_Pictographic}\p{Emoji_Component}]*$")
    {
        Ok(regex) => regex,
        Err(err) => unreachable!("invalid constant emoji pattern: {err}"),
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
        .is_match(segment)
        .then_some(EMOJI_CHARS_PER_TOKEN)
}

fn estimate_cjk_tokens(segment: &str) -> u64 {
    let mut kana = 0u64;
    let mut other = 0u64;
    for c in segment.chars() {
        // Hiragana (U+3040..=U+309F) and katakana (U+30A0..=U+30FF).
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

/// `estimateSegmentTokens`: the branch order matches the JS source.
fn estimate_segment_tokens(segment: &str) -> u64 {
    if segment.chars().all(is_js_space) {
        // Whitespace counts a token only when it has structure: a newline followed by more
        // whitespace (indentation or a blank line).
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

/// `estimateTokenCount(text)`.
pub fn estimate_token_count(text: &str) -> u64 {
    let mut total = 0u64;
    let mut run: Option<(Class, usize)> = None;
    for (index, c) in text.char_indices() {
        let class = class_of(c);
        match run {
            Some((current, _)) if current == class => {}
            Some((_, start)) => {
                total += estimate_segment_tokens(&text[start..index]);
                run = Some((class, index));
            }
            None => run = Some((class, index)),
        }
    }
    if let Some((_, start)) = run {
        total += estimate_segment_tokens(&text[start..]);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::EMOJI_SEGMENT;

    #[test]
    fn emoji_pattern_compiles() {
        assert!(EMOJI_SEGMENT.is_match("🙂"));
        assert!(!EMOJI_SEGMENT.is_match("a"));
    }
}
