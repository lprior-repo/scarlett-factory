//! Regenerates the ICU4X collation data blob used by `mastra-pg`.
//!
//! Usage: collation-datagen <cldr-json-full-dir> <icuexportdata-dir> <unicode-ucd-dir> <out.postcard>
//! Pinned to CLDR 48.0.0 and ICU 78.2 (Node 20 `process.versions`), Han = Unihan.

use std::fs::File;
use std::path::Path;

use icu_collator::provider::MARKERS;
use icu_locale_core::locale;
use icu_provider::prelude::*;
use icu_provider_export::blob_exporter;
use icu_provider_export::prelude::*;
use icu_provider_source::{CollationRootHan, SourceDataProvider};

fn run(cldr: &str, icuexport: &str, rscd: &str, out: &str) -> Result<(), DataError> {
    let source = SourceDataProvider::new_custom()
        .with_cldr(Path::new(cldr))?
        .with_icuexport(Path::new(icuexport))?
        .with_unicode_rscd(Path::new(rscd))?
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, cldr, icuexport, rscd, out] = args.as_slice() else {
        eprintln!("usage: collation-datagen <cldr-dir> <icuexport-dir> <ucd-dir> <out.postcard>");
        std::process::exit(2);
    };
    if let Err(e) = run(cldr, icuexport, rscd, out) {
        eprintln!("collation-datagen failed: {e}");
        std::process::exit(1);
    }
}
