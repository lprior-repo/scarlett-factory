//! Port of `@mastra/core`'s `estimateTokenCount` heuristic. Text splits into maximal whitespace,
//! punctuation, and other runs; each run is scored by the first rule that applies.

use std::sync::LazyLock;

use regex::Regex;

use crate::js_string::{canonicalize_ignore_case, is_js_ws, utf16_len};

const DEFAULT_CHARS_PER_TOKEN: f64 = 6.0;
const SHORT_TOKEN_THRESHOLD: usize = 3;
const KANA_CHARS_PER_TOKEN: f64 = 1.35;
const PUNCTUATION: &[char] = &[
    '.', ',', '!', '?', ';', '(', ')', '{', '}', '[', ']', '<', '>', ':', '/', '\\', '|', '@', '#',
    '$', '%', '^', '&', '*', '+', '=', '`', '~', '_', '"', '-',
];

/// A case-insensitive character set (JS `/…/i` without `u`) with its average chars per token.
struct LanguageConfig {
    ranges: &'static [(char, char)],
    chars: &'static [char],
    chars_per_token: f64,
}

const LANGUAGE_CONFIGS: &[LanguageConfig] = &[
    LanguageConfig {
        ranges: &[],
        chars: &['\u{00E4}', '\u{00F6}', '\u{00FC}', '\u{00DF}', '\u{1E9E}'],
        chars_per_token: 2.6,
    },
    LanguageConfig {
        ranges: &[],
        chars: &[
            '\u{00E9}', '\u{00E8}', '\u{00EA}', '\u{00EB}', '\u{00E0}', '\u{00E2}', '\u{00EE}',
            '\u{00EF}', '\u{00F4}', '\u{00FB}', '\u{00F9}', '\u{00FC}', '\u{00FF}', '\u{00E7}',
            '\u{0153}', '\u{00E6}', '\u{00E1}', '\u{00ED}', '\u{00F3}', '\u{00FA}', '\u{00F1}',
        ],
        chars_per_token: 3.0,
    },
    LanguageConfig {
        ranges: &[],
        chars: &[
            '\u{0105}', '\u{0107}', '\u{0119}', '\u{0142}', '\u{0144}', '\u{00F3}', '\u{015B}',
            '\u{017A}', '\u{017C}', '\u{011B}', '\u{0161}', '\u{010D}', '\u{0159}', '\u{017E}',
            '\u{00FD}', '\u{016F}', '\u{00FA}', '\u{010F}', '\u{0165}', '\u{0148}',
        ],
        chars_per_token: 2.5,
    },
    LanguageConfig {
        ranges: &[('\u{0430}', '\u{044F}')],
        chars: &['\u{0451}'],
        chars_per_token: 4.0,
    },
    LanguageConfig {
        ranges: &[('\u{03AC}', '\u{03CE}')],
        chars: &[],
        chars_per_token: 2.75,
    },
];

static EMOJI_RUN: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "constant pattern, exercised by the vector replay"
    )]
    Regex::new(r"^\p{Extended_Pictographic}[\p{Extended_Pictographic}\p{Emoji_Component}]*$")
        .expect("constant pattern compiles")
});

#[derive(PartialEq, Eq, Clone, Copy)]
enum RunKind {
    Whitespace,
    Punctuation,
    Other,
}

fn kind_of(c: char) -> RunKind {
    if is_js_ws(c) {
        RunKind::Whitespace
    } else if PUNCTUATION.contains(&c) {
        RunKind::Punctuation
    } else {
        RunKind::Other
    }
}

/// True when a case-insensitive JS character class matches `c`.
fn class_matches_ci(c: char, config: &LanguageConfig) -> bool {
    let folded = canonicalize_ignore_case(c);
    config
        .chars
        .iter()
        .any(|&x| canonicalize_ignore_case(x) == folded)
        || config
            .ranges
            .iter()
            .any(|&(lo, hi)| (lo..=hi).any(|x| canonicalize_ignore_case(x) == folded))
}

fn language_chars_per_token(segment: &str) -> Option<f64> {
    if let Some(config) = LANGUAGE_CONFIGS
        .iter()
        .find(|config| segment.chars().any(|c| class_matches_ci(c, config)))
    {
        return Some(config.chars_per_token);
    }
    EMOJI_RUN.is_match(segment).then_some(0.75)
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x30FF | 0xFF00..=0xFFEF
        | 0x2E80..=0x2EFF | 0x31C0..=0x31EF | 0x3200..=0x32FF | 0x3300..=0x33FF
        | 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F
        | 0xD7B0..=0xD7FF)
}

fn cjk_tokens(segment: &str) -> usize {
    let mut kana = 0usize;
    let mut other = 0usize;
    for c in segment.chars() {
        if (0x3040..=0x30FF).contains(&(c as u32)) {
            kana += 1;
        } else {
            other += 1;
        }
    }
    other + (kana as f64 / KANA_CHARS_PER_TOKEN).ceil() as usize
}

fn segment_tokens(segment: &str, kind: RunKind) -> usize {
    match kind {
        RunKind::Whitespace => {
            let structured = segment.char_indices().any(|(index, c)| {
                c == '\n' && segment[index + 1..].chars().next().is_some_and(is_js_ws)
            });
            usize::from(structured)
        }
        RunKind::Punctuation | RunKind::Other => {
            if let Some(chars_per_token) = language_chars_per_token(segment) {
                return (segment.chars().count() as f64 / chars_per_token).ceil() as usize;
            }
            if segment.chars().any(is_cjk) {
                return cjk_tokens(segment);
            }
            if !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit()) {
                return utf16_len(segment).div_ceil(3);
            }
            let length = utf16_len(segment);
            if length <= SHORT_TOKEN_THRESHOLD {
                return 1;
            }
            if segment.chars().any(|c| PUNCTUATION.contains(&c)) {
                return length.div_ceil(2);
            }
            (length as f64 / DEFAULT_CHARS_PER_TOKEN).ceil() as usize
        }
    }
}

/// Estimated token count of `text`, matching `estimateTokenCount` in `@mastra/core`.
pub fn estimate_tokens(text: &str) -> usize {
    let mut rest = text;
    let mut total = 0;
    while let Some(first) = rest.chars().next() {
        let kind = kind_of(first);
        let end = rest
            .char_indices()
            .find(|&(_, c)| kind_of(c) != kind)
            .map_or(rest.len(), |(index, _)| index);
        let (run, tail) = rest.split_at(end);
        total += segment_tokens(run, kind);
        rest = tail;
    }
    total
}
