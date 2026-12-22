#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Last parent before the Node service was retired. Inventory only: never run
# historical code or copy its stale waivers, attestations or capture drivers.
original=5a4c59ae9f8980a49e510d41c91a9a924c92a4b6
if ! git cat-file -e "$original^{commit}"; then
  echo "Factory parity requires Git history containing $original" >&2
  exit 2
fi
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
git archive "$original" src package.json tsconfig.json rust/app-cases | tar -x -C "$stage"
cp verification/legacy-rust/parity/obligations-{source,bindings}.toml "$stage/rust/"
"${RUST_ANYTHING_BIN:-rust-anything}" obligations "$stage" --check --json
