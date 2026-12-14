#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
cargo test --locked --manifest-path "$root/../app/Cargo.toml" --bin dev pending_decisions_match_the_recorded_original
