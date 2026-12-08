//! `compare <blob> <corpus.tsv>`: replays Node 20 `localeCompare` expectations against a
//! generated blob. Corpus rows are `left<TAB>right<TAB>sign<TAB>class`.

use std::fs;
use std::path::Path;

use icu_collator::options::CollatorOptions;
use icu_collator::{Collator, CollatorPreferences};
use icu_provider::buf::AsDeserializingBufferProvider;
use icu_provider_blob::BlobDataProvider;
use std::collections::BTreeMap;

pub fn run(blob: &Path, corpus: &Path) -> Result<(), String> {
    let bytes = fs::read(blob).map_err(|e| format!("{}: {e}", blob.display()))?;
    let provider =
        BlobDataProvider::try_new_from_blob(bytes.into_boxed_slice()).map_err(|e| e.to_string())?;
    let collator = Collator::try_new_unstable(
        &provider.as_deserializing(),
        CollatorPreferences::default(),
        CollatorOptions::default(),
    )
    .map_err(|e| e.to_string())?;
    let collator = collator.as_borrowed();
    let text = fs::read_to_string(corpus).map_err(|e| format!("{}: {e}", corpus.display()))?;
    // class -> (rows, mismatches)
    let mut tally: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut first_bad = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let [left, right, sign, class] = f.as_slice() else {
            return Err(format!("malformed corpus row: {line:?}"));
        };
        let want: i8 = sign
            .parse()
            .map_err(|e: std::num::ParseIntError| e.to_string())?;
        let got = collator.compare(left, right) as i8;
        let entry = tally.entry((*class).to_string()).or_default();
        entry.0 += 1;
        if got != want {
            entry.1 += 1;
            if first_bad.len() < 5 {
                first_bad.push(format!("{left:?} {right:?} want {want} got {got}"));
            }
        }
    }
    let mut total_bad = 0;
    for (class, (rows, bad)) in &tally {
        println!("{class}: rows={rows} mismatches={bad}");
        total_bad += bad;
    }
    if total_bad == 0 {
        return Ok(());
    }
    Err(format!("{total_bad} mismatches; first: {first_bad:?}"))
}
