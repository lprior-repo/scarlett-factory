use icu_collator::options::CollatorOptions;
use icu_collator::{Collator, CollatorPreferences};
use icu_provider::buf::AsDeserializingBufferProvider;
use icu_provider_blob::BlobDataProvider;

use crate::pg::memory_threads::MemoryThreadError;

static COLLATION_BLOB: &[u8] = include_bytes!("collation_data/root.postcard");

pub fn id_collator() -> Result<Collator, MemoryThreadError> {
    let blob = BlobDataProvider::try_new_from_static_blob(COLLATION_BLOB)
        .map_err(|e| MemoryThreadError::Collation(e.to_string()))?;
    Collator::try_new_unstable(
        &blob.as_deserializing(),
        CollatorPreferences::default(),
        CollatorOptions::default(),
    )
    .map_err(|e| MemoryThreadError::Collation(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::id_collator;

    type R = Result<(), String>;

    const NODE_ORDER: [&str; 24] = [
        "", "_x", "-y", "A", "a b", "a!", "a.", "a1", "A1", "ab", "aB", "Ab", "AB", "apple",
        "Apple", "b-z", "bee", "Bee", "bz", "x_1", "x-1", "x1", "x10", "x9",
    ];

    const NODE_LATIN: [&str; 14] = [
        "e", "E", "é", "É", "ea", "eä", "éa", "ée", "Ée", "émile", "Émile", "résumé", "zed", "Zed",
    ];

    const NODE_STROKE: [&str; 14] = [
        "d", "đ", "ð", "dz", "e", "i", "ia", "ı", "j", "l", "ł", "lz", "o", "ø",
    ];

    const NODE_PAIRS: &str = include_str!("../../tests/pg/fixtures/locale_order_pairs.tsv");
    const NODE_FULL_PAIRS: &str =
        include_str!("../../tests/pg/fixtures/locale_order_pairs_full.tsv");
    const NODE_GAP_PAIRS: &str = include_str!("../../tests/pg/fixtures/locale_order_gap_pairs.tsv");

    fn sorted(ids: &[&str]) -> Result<Vec<String>, String> {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let collator = collator.as_borrowed();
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

    fn replay(fixture: &str, sign_column: usize) -> Result<usize, String> {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let collator = collator.as_borrowed();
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
        let collator = collator.as_borrowed();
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

    const EXT_B_PAIRS: &[(&str, &str, i8)] = &[
        ("𝐀𠀀😀B", "ａ文가", -1),
        ("文文中カ", "𠀀🇦𠀀", 1),
        ("中Ａ\u{3000}", "𠀀", 1),
        ("𠀀", "中", -1),
        ("𠀀Ba", "中あ中", -1),
    ];

    #[test]
    fn matches_node_localecompare_over_gap_class_pairs() -> R {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let collator = collator.as_borrowed();
        let mut mismatches = 0;
        for line in NODE_GAP_PAIRS.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let expected: i8 = f[2].parse().map_err(|e| format!("{e}: {line:?}"))?;
            if collator.compare(f[0], f[1]) as i8 != expected {
                mismatches += 1;
            }
        }
        match mismatches {
            0 => Ok(()),
            n => Err(format!("{n} mismatches over gap-class pairs")),
        }
    }

    #[test]
    fn matches_node_localecompare_over_ext_b_vs_bmp_han() -> R {
        let collator = id_collator().map_err(|e| e.to_string())?;
        let collator = collator.as_borrowed();
        let mismatches = EXT_B_PAIRS
            .iter()
            .filter(|(l, r, s)| collator.compare(l, r) as i8 != *s)
            .count();
        match mismatches {
            0 => Ok(()),
            n => Err(format!("{n}/{} Ext-B pairs mismatch", EXT_B_PAIRS.len())),
        }
    }
}
