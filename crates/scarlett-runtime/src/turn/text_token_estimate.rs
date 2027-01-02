use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TOKEN_ESTIMATE_VERSION: u8 = 8;
const TOKEN_ESTIMATE_SOURCE: &str = "v8:tokenx";
const TEXT_ESTIMATE_KIND: &str = "text";
const TOKEN_SPLIT_PATTERN: &str = r#"(?:[\x{0009}-\x{000D}\x{0020}\x{00A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]+|[.,!?;(){}\[\]<>:/\\|@#$%^&*+=`~_"-]+)"#;
const EMOJI_SEGMENT_PATTERN: &str =
    r"\A\p{Extended_Pictographic}[\p{Extended_Pictographic}\p{Emoji_Component}]*\z";

static TOKEN_SEPARATOR_REGEX: LazyLock<Result<Regex, TextTokenEstimateError>> =
    LazyLock::new(|| {
        Regex::new(TOKEN_SPLIT_PATTERN).map_err(|_| TextTokenEstimateError::RegexPatternUnavailable)
    });
static EMOJI_SEGMENT_REGEX: LazyLock<Result<Regex, TextTokenEstimateError>> = LazyLock::new(|| {
    Regex::new(EMOJI_SEGMENT_PATTERN).map_err(|_| TextTokenEstimateError::RegexPatternUnavailable)
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTokenEstimateError {
    RegexPatternUnavailable,
    InvalidSegmentBoundary,
    ArithmeticOverflow,
}

impl fmt::Display for TextTokenEstimateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegexPatternUnavailable => {
                formatter.write_str("token estimate Unicode pattern could not be compiled")
            }
            Self::InvalidSegmentBoundary => {
                formatter.write_str("token estimate produced an invalid UTF-8 segment boundary")
            }
            Self::ArithmeticOverflow => formatter.write_str("token estimate arithmetic overflow"),
        }
    }
}

impl std::error::Error for TextTokenEstimateError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextTokenEstimateAnnotation {
    pub v: u8,
    pub source: &'static str,
    pub key: String,
    pub tokens: usize,
}

impl TextTokenEstimateAnnotation {
    pub fn to_json_value(&self) -> Value {
        json!({
            "v": self.v,
            "source": self.source,
            "key": self.key,
            "tokens": self.tokens,
        })
    }
}

pub fn estimate_observational_memory_text_tokens(
    text: &str,
) -> Result<usize, TextTokenEstimateError> {
    if text.is_empty() {
        return Ok(0);
    }
    let separators = token_separator_regex()?;
    let emoji_pattern = emoji_segment_regex()?;
    let (cursor, tokens) = separators.find_iter(text).try_fold(
        (0_usize, 0_usize),
        |(cursor, tokens), separator| {
            let preceding = estimate_text_slice(text, cursor, separator.start(), emoji_pattern)?;
            let delimiter =
                estimate_text_slice(text, separator.start(), separator.end(), emoji_pattern)?;
            let tokens = checked_add_tokens(tokens, preceding)?;
            let tokens = checked_add_tokens(tokens, delimiter)?;
            Ok::<(usize, usize), TextTokenEstimateError>((separator.end(), tokens))
        },
    )?;
    let trailing = estimate_text_slice(text, cursor, text.len(), emoji_pattern)?;
    checked_add_tokens(tokens, trailing)
}

pub fn observational_memory_text_annotation(
    text: &str,
) -> Result<TextTokenEstimateAnnotation, TextTokenEstimateError> {
    let tokens = estimate_observational_memory_text_tokens(text)?;
    let digest = Sha256::digest(text.as_bytes());
    Ok(TextTokenEstimateAnnotation {
        v: TOKEN_ESTIMATE_VERSION,
        source: TOKEN_ESTIMATE_SOURCE,
        key: format!("{TEXT_ESTIMATE_KIND}:{digest:x}"),
        tokens,
    })
}

fn token_separator_regex() -> Result<&'static Regex, TextTokenEstimateError> {
    match &*TOKEN_SEPARATOR_REGEX {
        Ok(regex) => Ok(regex),
        Err(error) => Err(*error),
    }
}

fn emoji_segment_regex() -> Result<&'static Regex, TextTokenEstimateError> {
    match &*EMOJI_SEGMENT_REGEX {
        Ok(regex) => Ok(regex),
        Err(error) => Err(*error),
    }
}

fn estimate_text_slice(
    text: &str,
    start: usize,
    end: usize,
    emoji_pattern: &Regex,
) -> Result<usize, TextTokenEstimateError> {
    let segment = text
        .get(start..end)
        .ok_or(TextTokenEstimateError::InvalidSegmentBoundary)?;
    estimate_segment_tokens(segment, emoji_pattern)
}

fn estimate_segment_tokens(
    segment: &str,
    emoji_pattern: &Regex,
) -> Result<usize, TextTokenEstimateError> {
    if segment.is_empty() {
        return Ok(0);
    }
    if segment.chars().all(is_javascript_whitespace) {
        return Ok(if has_structured_whitespace(segment) {
            1
        } else {
            0
        });
    }
    if let Some((multiplier, divisor)) = language_chars_per_token(segment, emoji_pattern) {
        return ceil_scaled_ratio(segment.chars().count(), multiplier, divisor);
    }
    if segment.chars().any(is_cjk_character) {
        return estimate_cjk_tokens(segment);
    }
    let utf16_length = segment.encode_utf16().count();
    if segment.chars().all(|character| character.is_ascii_digit()) {
        return Ok(utf16_length.div_ceil(3));
    }
    if utf16_length <= 3 {
        return Ok(1);
    }
    if segment.chars().any(is_tokenx_punctuation) {
        return Ok(utf16_length.div_ceil(2));
    }
    Ok(utf16_length.div_ceil(6))
}

fn language_chars_per_token(segment: &str, emoji_pattern: &Regex) -> Option<(usize, usize)> {
    if segment.chars().any(is_german_character) {
        Some((5, 13))
    } else if segment.chars().any(is_french_character) {
        Some((1, 3))
    } else if segment.chars().any(is_polish_character) {
        Some((2, 5))
    } else if segment.chars().any(is_russian_character) {
        Some((1, 4))
    } else if segment.chars().any(is_greek_character) {
        Some((4, 11))
    } else if emoji_pattern.is_match(segment) {
        Some((4, 3))
    } else {
        None
    }
}

fn estimate_cjk_tokens(segment: &str) -> Result<usize, TextTokenEstimateError> {
    let (kana_count, other_count) = segment.chars().try_fold(
        (0_usize, 0_usize),
        |(kana_count, other_count), character| {
            if is_kana_character(character) {
                Ok((checked_add_tokens(kana_count, 1)?, other_count))
            } else {
                Ok((kana_count, checked_add_tokens(other_count, 1)?))
            }
        },
    )?;
    let kana_tokens = ceil_scaled_ratio(kana_count, 20, 27)?;
    checked_add_tokens(other_count, kana_tokens)
}

fn ceil_scaled_ratio(
    value: usize,
    multiplier: usize,
    divisor: usize,
) -> Result<usize, TextTokenEstimateError> {
    let quotient = (value / divisor)
        .checked_mul(multiplier)
        .ok_or(TextTokenEstimateError::ArithmeticOverflow)?;
    let remainder = (value % divisor)
        .checked_mul(multiplier)
        .ok_or(TextTokenEstimateError::ArithmeticOverflow)?
        .div_ceil(divisor);
    checked_add_tokens(quotient, remainder)
}

fn checked_add_tokens(left: usize, right: usize) -> Result<usize, TextTokenEstimateError> {
    left.checked_add(right)
        .ok_or(TextTokenEstimateError::ArithmeticOverflow)
}

fn is_javascript_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn has_structured_whitespace(segment: &str) -> bool {
    segment.char_indices().any(|(index, character)| {
        character == '\n'
            && segment
                .get(index.saturating_add(1)..)
                .and_then(|tail| tail.chars().next())
                .is_some_and(is_javascript_whitespace)
    })
}

fn is_tokenx_punctuation(character: char) -> bool {
    matches!(
        character,
        '.' | ','
            | '!'
            | '?'
            | ';'
            | '('
            | ')'
            | '{'
            | '}'
            | '['
            | ']'
            | '<'
            | '>'
            | ':'
            | '/'
            | '\\'
            | '|'
            | '@'
            | '#'
            | '$'
            | '%'
            | '^'
            | '&'
            | '*'
            | '+'
            | '='
            | '`'
            | '~'
            | '_'
            | '"'
            | '-'
    )
}

fn is_german_character(character: char) -> bool {
    matches!(character, 'ä' | 'Ä' | 'ö' | 'Ö' | 'ü' | 'Ü' | 'ß' | 'ẞ')
}

fn is_french_character(character: char) -> bool {
    matches!(
        character,
        'é' | 'É'
            | 'è'
            | 'È'
            | 'ê'
            | 'Ê'
            | 'ë'
            | 'Ë'
            | 'à'
            | 'À'
            | 'â'
            | 'Â'
            | 'î'
            | 'Î'
            | 'ï'
            | 'Ï'
            | 'ô'
            | 'Ô'
            | 'û'
            | 'Û'
            | 'ù'
            | 'Ù'
            | 'ü'
            | 'Ü'
            | 'ÿ'
            | 'Ÿ'
            | 'ç'
            | 'Ç'
            | 'œ'
            | 'Œ'
            | 'æ'
            | 'Æ'
            | 'á'
            | 'Á'
            | 'í'
            | 'Í'
            | 'ó'
            | 'Ó'
            | 'ú'
            | 'Ú'
            | 'ñ'
            | 'Ñ'
    )
}

fn is_polish_character(character: char) -> bool {
    matches!(
        character,
        'ą' | 'Ą'
            | 'ć'
            | 'Ć'
            | 'ę'
            | 'Ę'
            | 'ł'
            | 'Ł'
            | 'ń'
            | 'Ń'
            | 'ó'
            | 'Ó'
            | 'ś'
            | 'Ś'
            | 'ź'
            | 'Ź'
            | 'ż'
            | 'Ż'
            | 'ě'
            | 'Ě'
            | 'š'
            | 'Š'
            | 'č'
            | 'Č'
            | 'ř'
            | 'Ř'
            | 'ž'
            | 'Ž'
            | 'ý'
            | 'Ý'
            | 'ů'
            | 'Ů'
            | 'ú'
            | 'Ú'
            | 'ď'
            | 'Ď'
            | 'ť'
            | 'Ť'
            | 'ň'
            | 'Ň'
    )
}

fn is_russian_character(character: char) -> bool {
    let code_point = u32::from(character);
    (0x0430..=0x044F).contains(&code_point)
        || code_point == 0x0451
        || (0x0410..=0x042F).contains(&code_point)
        || code_point == 0x0401
}

fn is_greek_character(character: char) -> bool {
    let lower_code_point = |value: char| (0x03AC..=0x03CE).contains(&u32::from(value));
    lower_code_point(character) || character.to_lowercase().any(lower_code_point)
}

fn is_cjk_character(character: char) -> bool {
    let code_point = u32::from(character);
    (0x4E00..=0x9FFF).contains(&code_point)
        || (0x3400..=0x4DBF).contains(&code_point)
        || (0x3000..=0x30FF).contains(&code_point)
        || (0xFF00..=0xFFEF).contains(&code_point)
        || (0x2E80..=0x2EFF).contains(&code_point)
        || (0x31C0..=0x31EF).contains(&code_point)
        || (0x3200..=0x32FF).contains(&code_point)
        || (0x3300..=0x33FF).contains(&code_point)
        || (0xAC00..=0xD7AF).contains(&code_point)
        || (0x1100..=0x11FF).contains(&code_point)
        || (0x3130..=0x318F).contains(&code_point)
        || (0xA960..=0xA97F).contains(&code_point)
        || (0xD7B0..=0xD7FF).contains(&code_point)
}

fn is_kana_character(character: char) -> bool {
    (0x3040..=0x30FF).contains(&u32::from(character))
}

#[cfg(test)]
mod tests {
    use super::{
        TextTokenEstimateError, ceil_scaled_ratio, checked_add_tokens,
        estimate_observational_memory_text_tokens,
    };

    #[test]
    fn scaled_token_ratios_round_up_only_past_boundaries() {
        assert_eq!(ceil_scaled_ratio(26, 20, 27), Ok(20));
        assert_eq!(ceil_scaled_ratio(27, 20, 27), Ok(20));
        assert_eq!(ceil_scaled_ratio(28, 20, 27), Ok(21));
    }

    #[test]
    fn scaled_token_ratios_handle_large_inputs_and_report_overflow() {
        assert_eq!(
            ceil_scaled_ratio(usize::MAX, 2, 3),
            Ok((usize::MAX / 3) * 2 + ((usize::MAX % 3) * 2).div_ceil(3)),
        );
        assert_eq!(
            ceil_scaled_ratio(usize::MAX, 2, 1),
            Err(TextTokenEstimateError::ArithmeticOverflow),
        );
        assert_eq!(
            checked_add_tokens(usize::MAX, 1),
            Err(TextTokenEstimateError::ArithmeticOverflow),
        );
    }

    #[test]
    fn oversized_text_token_estimates_keep_boundary_rounding() -> Result<(), TextTokenEstimateError>
    {
        let exact = "ä".repeat(131_066);
        let above = "ä".repeat(131_067);
        assert_eq!(estimate_observational_memory_text_tokens(&exact)?, 50_410);
        assert_eq!(estimate_observational_memory_text_tokens(&above)?, 50_411);
        Ok(())
    }
}
