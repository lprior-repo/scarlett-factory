#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  out=$(cargo test --locked --offline --manifest-path "$root/../app/Cargo.toml" -p dev --no-run 2>&1)
  printf '%s\n' "$out" >&2
  bin=$(grep -E '^\s*Executable .*src/main\.rs \(([^)]+)\)' <<< "$out" | sed -E 's/^\s*Executable .*src\/main\.rs \(//; s/\)\s*$//')
  [[ -n $bin && -x $bin ]]
  bin_dir=${XDG_CACHE_HOME:-$HOME/.cache}/scarlett-dev-bin
  mkdir -p -- "$bin_dir"
  bin_dir=$(cd -- "$bin_dir" && pwd -P)
  staged=$(mktemp -- "$bin_dir/.dev-test-replay.XXXXXXXX")
  trap 'rm -f -- "$staged"' EXIT
  cp -- "$bin" "$staged"
  chmod 0555 -- "$staged"
  digest=$(sha256sum < "$staged")
  digest=${digest%% *}
  published="$bin_dir/dev-test-replay-$digest"
  if ! ln -T -- "$staged" "$published" 2>/dev/null; then
    if [[ ! -L $published && -f $published && -x $published ]]; then
      mode=$(stat -c %a -- "$published")
      existing=$(sha256sum < "$published")
      if (( (8#$mode & 0222) == 0 )) && [[ ${existing%% *} == "$digest" ]]; then
        printf '%s\n' "$published"
        exit
      fi
    fi
    printf 'replay-test-binary: refusing unusable cache entry %s\n' "$published" >&2
    exit 1
  fi
  printf '%s\n' "$published"
  exit
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" --inner
fi
exec /bin/bash "${BASH_SOURCE[0]}" --inner
