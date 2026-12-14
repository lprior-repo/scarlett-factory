#!/usr/bin/env bash
set -euo pipefail

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
root=$(realpath -e -- "$source_dir/../..")
output=$(cargo test --locked --manifest-path "$root/rust/app/Cargo.toml" --bin dev \
  units::factory_sandbox_env_input::tests::prints_integration_readiness_seed -- --exact --nocapture 2>&1) || {
  printf '%s\n' "$output" >&2
  exit 1
}
seeds=$(sed -n 's/^INTEGRATION_READINESS_SEEDS=//p' <<<"$output")
[[ $(wc -l <<<"$seeds") == 1 ]] || {
  printf 'Expected exactly one test seed payload.\n%s\n' "$output" >&2
  exit 1
}
jq -e 'type == "object" and (keys == ["corrupt", "healthy", "mismatch"]) and all(.[]; type == "string")' \
  <<<"$seeds" >/dev/null
printf '%s\n' "$seeds"
