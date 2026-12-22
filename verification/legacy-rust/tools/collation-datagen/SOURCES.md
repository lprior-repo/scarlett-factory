# collation-datagen sources

The embedded blob `rust/scarlett-pg/src/collation_data/root.postcard` is produced from
these immutable inputs. `checksums.sha256` pins them; the generator refuses to run if any
differs.

| Input | Version | URL | sha256 |
|---|---|---|---|
| CLDR JSON (full) | 48.0.0 | https://github.com/unicode-org/cldr-json/releases/download/48.0.0/cldr-48.0.0-json-full.zip | 25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e |
| ICU4X icuexportdata | ICU 78.2 (`release-78.2`) | https://github.com/unicode-org/icu/releases/download/release-78.2/icu4x-icuexportdata-78.2.zip | 188cfc25d20229cc67331b9fbf3699a8d6ed7b62bef9cf0e6e004163795e77f8 |
| Unicode UCD | 17.0.0 | https://www.unicode.org/Public/17.0.0/ucd/UCD.zip | 2066d1909b2ea93916ce092da1c0ee4808ea3ef8407c94b4f14f5b7eb263d28e |
| Unihan | 17.0.0 | https://www.unicode.org/Public/17.0.0/ucd/Unihan.zip | f7a48b2b545acfaa77b2d607ae28747404ce02baefee16396c5d2d7a8ef34b5e |

Han ordering: `CollationRootHan::Unihan`, matching Node 20 `localeCompare` (ICU 78.2).

## Regenerate

```
rust/tools/collation-datagen/fetch.sh /tmp/dg/W
cargo run --release --offline --manifest-path rust/tools/collation-datagen/Cargo.toml -- \
  rust/tools/collation-datagen/checksums.sha256 /tmp/dg/W rust/scarlett-pg/src/collation_data/root.postcard
sha256sum rust/scarlett-pg/src/collation_data/root.postcard
# df139dc26a632e00d7fb30359c4938b8d1b0bb5d0e94ba7f2057ef5efcc61c76
```

Verified: a fresh `fetch.sh` run regenerates the blob byte-identically, twice in a row.

## Verify against Node

```
rust/tools/collation-datagen/fuzz/fuzz_corpus.sh /tmp/fuzz.tsv /path/to/node   # Node 20, ICU 78.2
rust/tools/collation-datagen/fuzz/verify.sh rust/scarlett-pg/src/collation_data/root.postcard /tmp/fuzz.tsv
```

300,000 seeded rows, 0 mismatches.
