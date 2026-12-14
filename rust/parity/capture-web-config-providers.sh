#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  exec bash "$root/capture-web-provider-key.sh" "$@"
fi
if [[ ${1:-} == --receipt ]]; then
  jq -cS '.requests[].body | objects | .models | arrays | select(length > 0)' "$2" |
    while IFS= read -r models; do
      printf %s "$models" | sha256sum | cut -d' ' -f1
    done >"$LAB/model-hashes"
  jq --rawfile hashes "$LAB/model-hashes" '
    ($hashes | split("\n")) as $digests |
    reduce (.requests | keys[]) as $i ({data:., next:0};
      if ((.data.requests[$i].body | objects | .models | arrays | length > 0) // false) then
        .next as $n | .data.requests[$i].body.models |= {length:length,sha256:$digests[$n]} | .next += 1
      else . end) | .data' "$2"
  exit
fi
exec bash "$root/capture-controller-lab.sh" web-config-providers "$@"
