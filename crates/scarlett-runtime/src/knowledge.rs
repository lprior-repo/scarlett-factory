pub mod findings;
use jiff::Timestamp;
use serde_json::Value as Json;
use unicode_normalization_alignments::UnicodeNormalization;

pub const MAX_SEARCH_WORDS: usize = 16;
pub const MAX_SEARCH_WORD_LENGTH: usize = 128;
pub const MAX_SEQUENCE_TYPE_FILTER: usize = 20;
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeError(pub String);

impl std::fmt::Display for KnowledgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for KnowledgeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitKind {
    Page,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRank {
    pub tier: u8,
    pub score: u64,
    pub matched: u64,
    pub points: u64,
    pub updated_at: Timestamp,
    pub kind: HitKind,
    pub id: String,
}

pub fn canonical_name(name: &str) -> String {
    name.nfkc()
        .map(|(character, _)| character)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn search_phrase(query: &str) -> String {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn search_words(query: &str) -> Result<Vec<String>, KnowledgeError> {
    let mut words = Vec::new();
    for raw in query.split_whitespace() {
        let length = raw.chars().count();
        if length > MAX_SEARCH_WORD_LENGTH {
            return Err(KnowledgeError(format!(
                "Knowledge search words can be at most {MAX_SEARCH_WORD_LENGTH} characters; one word has {length}"
            )));
        }
        for piece in piece_words(raw) {
            if words.len() == MAX_SEARCH_WORDS {
                break;
            }
            let word = piece.to_lowercase();
            if !words.contains(&word) {
                words.push(word);
            }
        }
    }
    Ok(words)
}

fn piece_words(piece: &str) -> Vec<String> {
    if !piece.chars().any(is_cjk) {
        return vec![piece.to_owned()];
    }
    let mut words = Vec::new();
    let mut run = String::new();
    let mut plain = String::new();
    for character in piece.chars() {
        if is_cjk(character) {
            push_plain(&mut plain, &mut words);
            run.push(character);
        } else {
            if !run.is_empty() {
                cjk_words(&run, &mut words);
                run.clear();
            }
            plain.push(character);
        }
    }
    push_plain(&mut plain, &mut words);
    if !run.is_empty() {
        cjk_words(&run, &mut words);
    }
    words
}

fn push_plain(plain: &mut String, words: &mut Vec<String>) {
    for word in plain.split(is_cjk_punctuation) {
        if word.chars().any(|character| character.is_alphanumeric()) {
            words.push(word.to_owned());
        }
    }
    plain.clear();
}

fn cjk_words(run: &str, words: &mut Vec<String>) {
    let letters: Vec<char> = run.chars().collect();
    if letters.len() == 1 {
        words.push(run.to_owned());
    }
    for pair in letters.windows(2) {
        words.push(pair.iter().collect());
    }
}

fn is_cjk(character: char) -> bool {
    matches!(character as u32,
        0x2e80..=0x2fff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff |
        0x3040..=0x30ff | 0xac00..=0xd7af | 0x1100..=0x11ff |
        0x20000..=0x2fa1f)
}

fn is_cjk_punctuation(character: char) -> bool {
    matches!(character as u32,
        0x3000..=0x303f | 0x30fb | 0xfe10..=0xfe1f | 0xfe30..=0xfe4f |
        0xfe50..=0xfe6f | 0xff01..=0xff0f | 0xff1a..=0xff20 | 0xff3b..=0xff40 |
        0xff5b..=0xff65 | 0x2010..=0x2027)
}

pub fn search_term_weights(document_frequency: &[u64], total: u64) -> Vec<u64> {
    document_frequency
        .iter()
        .map(|count| {
            let count = *count as f64;
            let total = total as f64;
            (1000.0 * (1.0 + (total - count + 0.5) / (count + 0.5)).ln())
                .round()
                .max(1.0) as u64
        })
        .collect()
}

pub fn compare_search_hits(left: &SearchRank, right: &SearchRank) -> std::cmp::Ordering {
    left.tier
        .cmp(&right.tier)
        .then_with(|| right.score.cmp(&left.score))
        .then_with(|| right.matched.cmp(&left.matched))
        .then_with(|| right.points.cmp(&left.points))
        .then_with(|| right.updated_at.cmp(&left.updated_at))
        .then_with(|| match (left.kind, right.kind) {
            (HitKind::Page, HitKind::Note) => std::cmp::Ordering::Less,
            (HitKind::Note, HitKind::Page) => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        })
        .then_with(|| left.id.cmp(&right.id))
}

pub fn field_points(name: bool, description: bool, body: bool) -> u64 {
    if name {
        3
    } else if description {
        2
    } else if body {
        1
    } else {
        0
    }
}

pub fn sequence_item_search_text(
    title: Option<&str>,
    body: Option<&str>,
    links: &Json,
    properties: Option<&Json>,
) -> String {
    let mut parts = Vec::new();
    for text in [title, body]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
    {
        parts.push(text.to_owned());
    }
    if let Some(links) = links.as_array() {
        for link in links {
            if let Some(title) = link
                .get("title")
                .and_then(Json::as_str)
                .filter(|title| !title.is_empty())
            {
                parts.push(title.to_owned());
            }
        }
    }
    if let Some(properties) = properties.and_then(Json::as_object) {
        for value in properties.values() {
            let values: Vec<&Json> = value
                .as_array()
                .map_or_else(|| vec![value], |values| values.iter().collect());
            for value in values {
                if let Some(text) = value.as_str() {
                    parts.push(text.to_owned());
                }
            }
        }
    }
    parts.join("\n").to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceTypeFilter {
    pub types: Vec<String>,
    pub untyped: bool,
}

pub fn sequence_type_filter(
    types: Option<&[String]>,
    untyped: bool,
) -> Result<Option<SequenceTypeFilter>, KnowledgeError> {
    if let Some(types) = types {
        if types.is_empty() || types.len() > MAX_SEQUENCE_TYPE_FILTER {
            return Err(KnowledgeError(format!(
                "A sequence type filter takes 1 to {MAX_SEQUENCE_TYPE_FILTER} types."
            )));
        }
        if types.iter().any(|item| !valid_sequence_item_type(item)) {
            return Err(KnowledgeError(
                "A sequence type filter takes item type keys only.".into(),
            ));
        }
    }
    if types.is_none() && !untyped {
        return Ok(None);
    }
    Ok(Some(SequenceTypeFilter {
        types: types.unwrap_or_default().to_vec(),
        untyped,
    }))
}

pub fn sequence_type_matches(filter: Option<&SequenceTypeFilter>, item_type: Option<&str>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    match item_type {
        None => filter.untyped,
        Some(item_type) => filter.types.iter().any(|item| item == item_type),
    }
}

fn valid_sequence_item_type(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value.len() <= 64
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceCursor {
    Timeline { occurred_at: i64, id: String },
    TimelineNull { id: String },
    Position { position: String, id: String },
    PositionNull { id: String },
}

pub fn decode_sequence_cursor(
    cursor: &str,
    position: bool,
) -> Result<SequenceCursor, KnowledgeError> {
    let invalid = || KnowledgeError("Invalid sequence cursor".into());
    if let Some(id) = cursor.strip_prefix('n') {
        if id.is_empty() {
            return Err(invalid());
        }
        return Ok(if position {
            SequenceCursor::PositionNull { id: id.to_owned() }
        } else {
            SequenceCursor::TimelineNull { id: id.to_owned() }
        });
    }
    if position {
        let Some((key, id)) = cursor
            .strip_prefix('p')
            .and_then(|value| value.split_once('_'))
        else {
            return Err(invalid());
        };
        if key.is_empty()
            || id.is_empty()
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
        {
            return Err(invalid());
        }
        return Ok(SequenceCursor::Position {
            position: key.to_owned(),
            id: id.to_owned(),
        });
    }
    let Some((millis, id)) = cursor
        .strip_prefix('t')
        .and_then(|value| value.split_once('_'))
    else {
        return Err(invalid());
    };
    let digits = millis.strip_prefix('-').unwrap_or(millis);
    if id.is_empty() || digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    let occurred_at = millis.parse::<i64>().map_err(|_| invalid())?;
    if occurred_at.unsigned_abs() > MAX_SAFE_INTEGER as u64 {
        return Err(invalid());
    }
    Ok(SequenceCursor::Timeline {
        occurred_at,
        id: id.to_owned(),
    })
}

pub fn epoch_millis(timestamp: Timestamp) -> i64 {
    timestamp
        .as_second()
        .saturating_mul(1_000)
        .saturating_add((timestamp.subsec_nanosecond() as i64).div_euclid(1_000_000))
}

pub fn encode_sequence_cursor(
    occurred_at: Option<Timestamp>,
    position: Option<&str>,
    position_sequence: bool,
    id: &str,
) -> String {
    if position_sequence {
        return match position {
            Some(position) => format!("p{position}_{id}"),
            None => format!("n{id}"),
        };
    }
    match occurred_at {
        Some(date) => format!("t{}_{id}", epoch_millis(date)),
        None => format!("n{id}"),
    }
}

pub fn valid_offset_cursor(cursor: &str) -> Result<usize, KnowledgeError> {
    if cursor == "0"
        || (cursor.starts_with(|character: char| ('1'..='9').contains(&character))
            && cursor.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return cursor.parse::<usize>().map_err(|_| {
            KnowledgeError("Invalid Knowledge cursor: this store cannot decode it".into())
        });
    }
    Err(KnowledgeError(
        "Invalid Knowledge cursor: this store cannot decode it".into(),
    ))
}

pub fn compare_positions(left: Option<&str>, right: Option<&str>) -> std::cmp::Ordering {
    match (left, right) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(left), Some(right)) => left.cmp(right),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_words_match_upstream_limits_and_cjk() {
        assert_eq!(
            search_words("Hello hello WORLD").unwrap(),
            vec!["hello", "world"]
        );
        assert_eq!(search_words("日本語").unwrap(), vec!["日本", "本語"]);
        assert_eq!(search_words("客户A").unwrap(), vec!["客户", "a"]);
        assert_eq!(search_words("日").unwrap(), vec!["日"]);
        assert!(
            search_words(&"x".repeat(129))
                .unwrap_err()
                .0
                .ends_with("129")
        );
        assert_eq!(canonical_name("  Ｒｅｆｕｎｄ   Pölicy "), "refund pölicy");
        assert_eq!(
            search_phrase("  Ｒｅｆｕｎｄ   Pölicy "),
            "ｒｅｆｕｎｄ pölicy"
        );
    }

    #[test]
    fn search_term_weights_follow_scaled_bm25_idf() {
        assert_eq!(search_term_weights(&[0, 1, 10], 10), vec![3091, 1992, 47]);
        assert_eq!(search_term_weights(&[0], 0), vec![693]);
    }

    #[test]
    fn epoch_millis_floors_toward_negative_infinity() {
        assert_eq!(epoch_millis(Timestamp::from_millisecond(0).unwrap()), 0);
        assert_eq!(epoch_millis(Timestamp::from_microsecond(-400).unwrap()), -1);
        assert_eq!(epoch_millis(Timestamp::from_microsecond(-700).unwrap()), -1);
        assert_eq!(
            epoch_millis(Timestamp::from_microsecond(-1_900).unwrap()),
            -2
        );
        assert_eq!(epoch_millis(Timestamp::from_microsecond(200).unwrap()), 0);
        assert_eq!(
            epoch_millis(Timestamp::from_millisecond(1_767_225_600_000).unwrap()),
            1_767_225_600_000
        );
    }

    #[test]
    fn sequence_cursors_and_filters_match_upstream() {
        assert_eq!(
            encode_sequence_cursor(
                Some(Timestamp::from_millisecond(-1).unwrap()),
                None,
                false,
                "item:with_underscores"
            ),
            "t-1_item:with_underscores"
        );
        assert_eq!(encode_sequence_cursor(None, None, false, "item"), "nitem");
        assert_eq!(encode_sequence_cursor(None, None, true, "item"), "nitem");
        assert_eq!(
            decode_sequence_cursor("nitem", false).unwrap(),
            SequenceCursor::TimelineNull { id: "item".into() }
        );
        assert_eq!(
            decode_sequence_cursor("nitem", true).unwrap(),
            SequenceCursor::PositionNull { id: "item".into() }
        );
        assert_eq!(
            decode_sequence_cursor("t-1_item:with_underscores", false).unwrap(),
            SequenceCursor::Timeline {
                occurred_at: -1,
                id: "item:with_underscores".into()
            }
        );
        assert_eq!(
            decode_sequence_cursor("pa0z_x_y", true).unwrap(),
            SequenceCursor::Position {
                position: "a0z".into(),
                id: "x_y".into()
            }
        );
        for cursor in [
            "bad",
            "tNaN_id",
            "t9007199254740992_id",
            "t0_",
            "p_id",
            "pA_id",
            "p1_",
        ] {
            assert!(decode_sequence_cursor(cursor, cursor.starts_with('p')).is_err());
        }
        assert!(sequence_type_filter(Some(&["Bad".into()]), false).is_err());
        assert!(sequence_type_matches(
            sequence_type_filter(None, true).unwrap().as_ref(),
            None
        ));
    }

    #[test]
    fn sequence_search_text_uses_only_upstream_fields() {
        let links = serde_json::json!([{"url":"https://example.invalid","title":"Link"}]);
        let properties = serde_json::json!({"text":"Value","array":["Inside",2],"number":3});
        assert_eq!(
            sequence_item_search_text(Some("Title"), None, &links, Some(&properties)),
            "title\nlink\nvalue\ninside"
        );
        assert_eq!(sequence_item_search_text(None, None, &Json::Null, None), "");
    }

    #[test]
    fn missing_positions_sort_last() {
        assert_eq!(
            compare_positions(None, Some("a")),
            std::cmp::Ordering::Greater
        );
        assert_eq!(compare_positions(Some("a"), None), std::cmp::Ordering::Less);
    }
}
