#!/usr/bin/env bash
# Fetches the pinned upstream archives for collation-datagen, verifies them against
# checksums.sha256, and extracts the Unicode 17 UCD tree the generator reads.
# Usage: fetch.sh <input-root>   (then run the generator; see SOURCES.md)
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="${1:?usage: fetch.sh <input-root>}"
mkdir -p "$root/ucd"
cd "$root"

fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }
fetch https://github.com/unicode-org/cldr-json/releases/download/48.0.0/cldr-48.0.0-json-full.zip cldr-48.0.0-json-full.zip
fetch https://github.com/unicode-org/icu/releases/download/release-78.2/icu4x-icuexportdata-78.2.zip icu4x-icuexportdata-78.2.zip
fetch https://www.unicode.org/Public/17.0.0/ucd/UCD.zip ucd/UCD.zip
fetch https://www.unicode.org/Public/17.0.0/ucd/Unihan.zip ucd/Unihan.zip

sha256sum -c "$here/checksums.sha256"
unzip -q -o ucd/UCD.zip -d ucd
unzip -q -o ucd/Unihan.zip -d ucd
echo "inputs ready in $root"
