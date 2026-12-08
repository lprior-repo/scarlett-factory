//! Message-id order matching Node `localeCompare` (ICU root/en-US tailoring, default options), via ICU4X.

use icu_collator::options::CollatorOptions;
use icu_collator::{CollatorBorrowed, CollatorPreferences};

use crate::memory_threads::MemoryThreadError;

/// Collator with `Intl.Collator` defaults: tertiary strength, non-ignorable punctuation,
/// numeric off, case-first off.
pub(crate) fn id_collator() -> Result<CollatorBorrowed<'static>, MemoryThreadError> {
    CollatorBorrowed::try_new(CollatorPreferences::default(), CollatorOptions::default())
        .map_err(|e| MemoryThreadError::Collation(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::id_collator;

    type R = Result<(), String>;

    /// Node 20 `localeCompare` order over these ids.
    const NODE_ORDER: [&str; 24] = [
        "", "_x", "-y", "A", "a b", "a!", "a.", "a1", "A1", "ab", "aB", "Ab", "AB", "apple",
        "Apple", "b-z", "bee", "Bee", "bz", "x_1", "x-1", "x1", "x10", "x9",
    ];

    /// Node 20 `localeCompare` order over accented Latin ids.
    const NODE_LATIN: [&str; 14] = [
        "e", "E", "é", "É", "ea", "eä", "éa", "ée", "Ée", "émile", "Émile", "résumé", "zed", "Zed",
    ];

    /// Node 20 `localeCompare` order over stroke and separate-primary letters.
    const NODE_STROKE: [&str; 14] = [
        "d", "đ", "ð", "dz", "e", "i", "ia", "ı", "j", "l", "ł", "lz", "o", "ø",
    ];

    /// Node 20 `localeCompare` captured over 20000 random Latin ids: `left TAB right TAB sign`.
    const NODE_PAIRS: &str = include_str!("../tests/fixtures/locale_order_pairs.tsv");
    /// Node 20 `localeCompare` over 30000 pairs drawn from every in-scope class.
    const NODE_FULL_PAIRS: &str = include_str!("../tests/fixtures/locale_order_pairs_full.tsv");
    /// Node 20 `localeCompare` over Arabic, astral and mark-only pairs: `left TAB right TAB sign TAB class`.
    const NODE_GAP_PAIRS: &str = include_str!("../tests/fixtures/locale_order_gap_pairs.tsv");

    fn sorted(ids: &[&str]) -> Result<Vec<String>, String> {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let mut out: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
        out.sort_by(|a, b| collator.compare(a, b));
        Ok(out)
    }

    fn expect_sorted(input: &[&str], expected: &[&str]) -> R {
        let mut reversed = input.to_vec();
        reversed.reverse();
        let got = sorted(&reversed)?;
        if got == expected {
            Ok(())
        } else {
            Err(format!("sorted {got:?}, Node {expected:?}"))
        }
    }

    /// Replays `left TAB right TAB sign` rows; returns the number of mismatching rows.
    fn replay(fixture: &str, sign_column: usize) -> Result<usize, String> {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let mut mismatches = 0;
        for line in fixture.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            let (left, right) = (fields[0], fields[1]);
            let expected: i8 = fields
                .get(sign_column)
                .ok_or_else(|| format!("malformed row {line:?}"))?
                .parse()
                .map_err(|e| format!("{e}: {line:?}"))?;
            if collator.compare(left, right) as i8 != expected {
                mismatches += 1;
            }
        }
        Ok(mismatches)
    }

    #[test]
    fn matches_node_localecompare_order() -> R {
        expect_sorted(&NODE_ORDER, &NODE_ORDER)
    }

    #[test]
    fn matches_node_localecompare_order_for_accents() -> R {
        expect_sorted(&NODE_LATIN, &NODE_LATIN)
    }

    #[test]
    fn matches_node_localecompare_order_for_stroke_letters() -> R {
        expect_sorted(&NODE_STROKE, &NODE_STROKE)
    }

    #[test]
    fn lower_case_sorts_before_upper_case_on_ties() -> R {
        let collator = id_collator().map_err(|e| e.to_string())?;
        if collator.compare("a", "A") == Ordering::Less
            && collator.compare("A", "b") == Ordering::Less
        {
            Ok(())
        } else {
            Err("a/A/b order differs from Node".to_owned())
        }
    }

    #[test]
    fn matches_node_localecompare_over_captured_pairs() -> R {
        match replay(NODE_PAIRS, 2)? {
            0 => Ok(()),
            n => Err(format!("{n} mismatches over captured Latin pairs")),
        }
    }

    #[test]
    fn matches_node_localecompare_over_full_in_scope_pairs() -> R {
        match replay(NODE_FULL_PAIRS, 2)? {
            0 => Ok(()),
            n => Err(format!("{n} mismatches over in-scope pairs")),
        }
    }

    /// Known ICU4X divergences from Node (ICU 78.2, CLDR 48): five U+20000+ vs BMP Han pairs
    /// (`KNOWN_GAP_EXT_B`) and 62 mark-only rows in the gap fixture. Pinned exactly so that a
    /// collator upgrade which fixes them fails here and forces the pins to be removed.
    const KNOWN_GAP_EXT_B: &[(&str, &str, i8)] = &[
        ("𝐀𠀀😀B", "ａ文가", -1),
        ("文文中カ", "𠀀🇦𠀀", 1),
        ("中Ａ\u{3000}", "𠀀", 1),
        ("𠀀", "中", -1),
        ("𠀀Ba", "中あ中", -1),
    ];

    #[test]
    fn matches_node_localecompare_over_gap_class_pairs() -> R {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let (mut strict, mut known) = (0, 0);
        for line in NODE_GAP_PAIRS.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let expected: i8 = f[2].parse().map_err(|e| format!("{e}: {line:?}"))?;
            if collator.compare(f[0], f[1]) as i8 != expected {
                if f[3] == "mark_only" {
                    known += 1;
                } else {
                    strict += 1;
                }
            }
        }
        match (strict, known) {
            (0, 62) => Ok(()),
            (0, n) => Err(format!(
                "known mark-only divergence changed: {n}, pinned 62"
            )),
            (n, _) => Err(format!("{n} mismatches over Arabic/astral pairs")),
        }
    }

    #[test]
    fn known_gap_cjk_ext_b_vs_bmp_han_is_pinned() -> R {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let diverging = KNOWN_GAP_EXT_B
            .iter()
            .filter(|(l, r, s)| collator.compare(l, r) as i8 != *s)
            .count();
        match diverging {
            n if n == KNOWN_GAP_EXT_B.len() => Ok(()),
            n => Err(format!(
                "{n}/{} Ext-B pins still diverge",
                KNOWN_GAP_EXT_B.len()
            )),
        }
    }
}
