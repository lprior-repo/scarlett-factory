//! Orders message ids the way `String.prototype.localeCompare` does under ICU root collation,
//! which Mastra's `_sortMessages` uses for ties. Strings are NFD-decomposed so accents become
//! secondary weights on their base letter. Exact for printable ASCII and Latin letters with
//! combining marks. Documented gaps: letters outside ASCII/Latin use code point order after the
//! ASCII weights, and multi-character expansions (for example `æ` as `ae`) are not reproduced.

use std::cmp::Ordering;

use unicode_normalization::UnicodeNormalization;

/// Primary order of printable ASCII under ICU root (space first, letters last).
const PRIMARY: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

/// Collation weights of one character: a combining mark has no primary weight.
#[derive(Clone, Copy)]
struct Weights {
    primary: Option<u32>,
    secondary: u32,
    tertiary: u8,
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
        let position = PRIMARY.chars().position(|p| p == c.to_ascii_lowercase())?;
        let primary = u32::try_from(position).ok();
        let tertiary = u8::from(c.is_ascii_uppercase());
        return Some(Weights {
            primary,
            secondary: 0,
            tertiary,
        });
    }
    Some(Weights {
        primary: Some(PRIMARY.len() as u32 + code),
        secondary: 0,
        tertiary: u8::from(c.is_uppercase()),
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
    fn lower_case_sorts_before_upper_case_on_ties() {
        assert!(compare_ids("a", "A").is_lt());
        assert!(compare_ids("A", "b").is_lt());
    }

    #[test]
    fn controls_are_ignorable() {
        assert!(compare_ids("a\u{1}", "a").is_eq());
    }
}
