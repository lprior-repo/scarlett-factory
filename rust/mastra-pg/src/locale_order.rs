//! Orders message ids the way `String.prototype.localeCompare` does under ICU root collation,
//! which Mastra's `_sortMessages` uses for ties. Strings are NFD-decomposed so accents become
//! secondary weights on their base letter. Exact for printable ASCII, Latin letters with
//! combining marks, and the non-decomposing Latin letters Node 20 orders as follows:
//! `đ ð ø ł` are a base letter plus a stroke secondary (`ø` after `o`, `ð` after `đ`), `ı` is a
//! primary between `i` and `j`, and `þ` is a primary after `z`. Documented gaps: `æ`, `œ` and `ß`
//! are multi-character expansions in ICU (`ae`, `oe`, `ss`) and are ordered by code point after
//! the ASCII weights instead, and other non-Latin letters use code point order after them.

use std::cmp::Ordering;

use unicode_normalization::UnicodeNormalization;

/// Primary order of printable ASCII under ICU root (space first, letters last).
const PRIMARY: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

/// Stroke letters: a base letter plus a secondary weight above every combining mark.
const STROKE_LETTERS: [(char, char, u32); 4] = [
    ('đ', 'd', 0x400),
    ('ð', 'd', 0x401),
    ('ø', 'o', 0x400),
    ('ł', 'l', 0x400),
];

/// Letters with their own primary, placed directly after an ASCII letter (`ı` after `i`).
const SEPARATE_PRIMARY: [(char, char); 2] = [('ı', 'i'), ('þ', 'z')];

/// Collation weights of one character: a combining mark has no primary weight.
#[derive(Clone, Copy)]
struct Weights {
    primary: Option<u32>,
    secondary: u32,
    tertiary: u8,
}

/// Primary of ASCII letter `base`, doubled so that a separate primary can sit just after it.
fn base_primary(base: char) -> Option<u32> {
    let position = PRIMARY.chars().position(|p| p == base)?;
    u32::try_from(position * 2).ok()
}

/// Weights of one NFD character; `None` for ignorable controls.
fn weights(c: char) -> Option<Weights> {
    let code = c as u32;
    if (0x300..=0x36F).contains(&code) {
        return Some(Weights {
            primary: None,
            secondary: code,
            tertiary: 0,
        });
    }
    if c.is_ascii() {
        if c.is_ascii_control() {
            return None;
        }
        return Some(Weights {
            primary: base_primary(c.to_ascii_lowercase()),
            secondary: 0,
            tertiary: u8::from(c.is_ascii_uppercase()),
        });
    }
    let tertiary = u8::from(c.is_uppercase());
    let lower = c.to_lowercase().next().unwrap_or(c);
    if let Some(&(_, base, secondary)) = STROKE_LETTERS.iter().find(|(s, _, _)| *s == lower) {
        return Some(Weights {
            primary: base_primary(base),
            secondary,
            tertiary,
        });
    }
    if let Some(&(_, after)) = SEPARATE_PRIMARY.iter().find(|(s, _)| *s == lower) {
        return Some(Weights {
            primary: base_primary(after).map(|p| p + 1),
            secondary: 0,
            tertiary,
        });
    }
    Some(Weights {
        primary: Some(PRIMARY.len() as u32 * 2 + code),
        secondary: 0,
        tertiary,
    })
}

fn keys(s: &str) -> impl Iterator<Item = Weights> + Clone + '_ {
    s.nfd().filter_map(weights)
}

/// Compares ids by primary weights over the whole string, then accents, then case.
/// Strings equal at all three levels compare `Equal`, as `localeCompare` returns 0.
pub(crate) fn compare_ids(left: &str, right: &str) -> Ordering {
    let (l, r) = (keys(left), keys(right));
    l.clone()
        .filter_map(|w| w.primary)
        .cmp(r.clone().filter_map(|w| w.primary))
        .then_with(|| {
            l.clone()
                .map(|w| w.secondary)
                .cmp(r.clone().map(|w| w.secondary))
        })
        .then_with(|| l.map(|w| w.tertiary).cmp(r.map(|w| w.tertiary)))
}

#[cfg(test)]
mod tests {
    use super::compare_ids;

    /// Expected order printed by Node 20 `localeCompare` over these ids.
    const NODE_ORDER: [&str; 24] = [
        "", "_x", "-y", "A", "a b", "a!", "a.", "a1", "A1", "ab", "aB", "Ab", "AB", "apple",
        "Apple", "b-z", "bee", "Bee", "bz", "x_1", "x-1", "x1", "x10", "x9",
    ];

    /// Expected order printed by Node 20 `localeCompare` over accented Latin ids.
    const NODE_LATIN: [&str; 14] = [
        "e", "E", "é", "É", "ea", "eä", "éa", "ée", "Ée", "émile", "Émile", "résumé", "zed", "Zed",
    ];

    /// Expected order printed by Node 20 `localeCompare` over stroke and separate-primary letters.
    const NODE_STROKE: [&str; 14] = [
        "d", "đ", "ð", "dz", "e", "i", "ia", "ı", "j", "l", "ł", "lz", "o", "ø",
    ];

    #[test]
    fn matches_node_localecompare_order() {
        let mut shuffled: Vec<&str> = NODE_ORDER.iter().rev().copied().collect();
        shuffled.sort_by(|a, b| compare_ids(a, b));
        assert_eq!(shuffled, NODE_ORDER);
    }

    #[test]
    fn matches_node_localecompare_order_for_accents() {
        let mut shuffled: Vec<&str> = NODE_LATIN.iter().rev().copied().collect();
        shuffled.sort_by(|a, b| compare_ids(a, b));
        assert_eq!(shuffled, NODE_LATIN);
    }

    #[test]
    fn matches_node_localecompare_order_for_stroke_letters() {
        let mut shuffled: Vec<&str> = NODE_STROKE.iter().rev().copied().collect();
        shuffled.sort_by(|a, b| compare_ids(a, b));
        assert_eq!(shuffled, NODE_STROKE);
    }

    #[test]
    fn lower_case_sorts_before_upper_case_on_ties() {
        assert!(compare_ids("a", "A").is_lt());
        assert!(compare_ids("A", "b").is_lt());
    }

    #[test]
    fn controls_are_ignorable() {
        assert!(compare_ids("a\u{1}", "a").is_eq());
    }
}
