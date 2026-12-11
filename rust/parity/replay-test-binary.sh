#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  out=$(cargo test --locked --offline --manifest-path "$root/../app/Cargo.toml" -p dev --no-run 2>&1)
  printf '%s\n' "$out" >&2
  bin=$(grep -E '^\s*Executable .*src/main\.rs \(([^)]+)\)' <<< "$out" | sed -E 's/^\s*Executable .*src\/main\.rs \(//; s/\)\s*$//')
  [[ -n $bin && -x $bin ]]
  mkdir -p /tmp/scarlett-dev-bin
  cp "$bin" /tmp/scarlett-dev-bin/dev-test-replay
  exit
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" --inner
fi
/bin/bash "${BASH_SOURCE[0]}" --inner
printf '%s\n' /tmp/scarlett-dev-bin/dev-test-replay
