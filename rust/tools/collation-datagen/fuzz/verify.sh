#!/usr/bin/env bash
# Replays a corpus from fuzz_corpus.sh through the Rust collator; exits non-zero on any mismatch.
# Usage: verify.sh <blob.postcard> <corpus.tsv>
set -euo pipefail
bin="${COLLATION_DATAGEN:-collation-datagen}"
"$bin" compare "${1:?blob}" "${2:?corpus}"
