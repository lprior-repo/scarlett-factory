//! Regenerates the ICU4X collation data blob used by `mastra-pg`.
//!
//! Usage: collation-datagen <checksums.sha256> <input-root> <out.postcard>
//!
//! `input-root` is produced by `fetch.sh` and must contain the archives listed in
//! `checksums.sha256` (sha256 of each is verified before any data is read). Pinned to
//! CLDR 48.0.0, ICU 78.2 (Node 20 `process.versions`), Unicode 17.0.0, Han = Unihan.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use icu_collator::provider::MARKERS;
use icu_locale_core::locale;
use icu_provider::prelude::*;
use icu_provider_export::blob_exporter;
use icu_provider_export::prelude::*;
use icu_provider_source::{CollationRootHan, SourceDataProvider};
use sha2::{Digest, Sha256};

mod compare;

const CLDR_ZIP: &str = "cldr-48.0.0-json-full.zip";
const ICUEXPORT_ZIP: &str = "icu4x-icuexportdata-78.2.zip";

fn verify(checksums: &Path, root: &Path) -> Result<(), String> {
    let list = File::open(checksums).map_err(|e| format!("{}: {e}", checksums.display()))?;
    let mut checked = 0;
    for line in BufReader::new(list).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Some((want, rel)) = line.split_once("  ") else {
            return Err(format!("malformed checksum line: {line:?}"));
        };
        let path = root.join(rel);
        let got = sha256_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if got != want {
            return Err(format!("sha256 mismatch for {rel}: want {want}, got {got}"));
        }
        checked += 1;
    }
    if checked == 0 {
        return Err("checksums file lists no inputs".into());
    }
    Ok(())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = File::open(path)?;
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn run(root: &Path, out: &str) -> Result<(), DataError> {
    let source = SourceDataProvider::new_custom()
        .with_cldr(&root.join(CLDR_ZIP))?
        .with_icuexport(&root.join(ICUEXPORT_ZIP))?
        .with_unicode_rscd(root)?
        .with_collation_root_han(CollationRootHan::Unihan);
    let fallbacker = LocaleFallbacker::try_new_unstable(&source)?;
    let driver = ExportDriver::new(
        [DataLocaleFamily::without_descendants(locale!("und").into())],
        DeduplicationStrategy::None.into(),
        fallbacker,
    )
    .with_markers(
        MARKERS
            .iter()
            .chain(icu_normalizer::provider::MARKERS)
            .chain([&icu_properties::provider::PropertyEnumCanonicalCombiningClassV1::INFO])
            .copied(),
    );
    let file = File::create(out).map_err(|e| DataError::custom("io").with_display_context(&e))?;
    let sink = blob_exporter::BlobExporter::new_with_sink(Box::new(file));
    driver.export(&source, sink)?;
    Ok(())
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [_, "compare", blob, corpus] => {
            if let Err(e) = compare::run(Path::new(blob), Path::new(corpus)) {
                fail(&format!("compare failed: {e}"));
            }
        }
        [_, checksums, root, out] => {
            let root = PathBuf::from(root);
            if let Err(e) = verify(Path::new(checksums), &root) {
                fail(&format!("collation-datagen input verification failed: {e}"));
            }
            if let Err(e) = run(&root, out) {
                fail(&format!("collation-datagen failed: {e}"));
            }
        }
        _ => fail(
            "usage: collation-datagen <checksums.sha256> <input-root> <out.postcard>\n       collation-datagen compare <blob.postcard> <corpus.tsv>",
        ),
    }
}
