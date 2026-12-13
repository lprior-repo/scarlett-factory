#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
manifest=${1:-$root/.mastra/mastra-packages.json}
mode=${2:---check}
[[ $mode == --check || $mode == --write ]] || { printf 'usage: %s [mastra-packages.json] [--check|--write]\n' "${0##*/}" >&2; exit 2; }
[[ -f $manifest ]] || { printf 'Mastra package manifest not found: %s\n' "$manifest" >&2; exit 2; }
command -v jq >/dev/null || { printf 'jq is required to regenerate Factory package metadata.\n' >&2; exit 2; }
command -v node >/dev/null || { printf 'node is required to capture the original process.version.\n' >&2; exit 2; }
tmp=$(mktemp "$(dirname -- "$manifest")/factory-status-voice-versions.XXXXXX")
trap 'rm -f "$tmp"' EXIT
jq -ce '[.[] | select((.name | type) == "string" and (.version | type) == "string")] | sort_by(.name)' "$manifest" | jq -ce --arg nodeVersion "$(node -p 'process.version')" '{packages: ., nodeVersion: $nodeVersion}' > "$tmp"
dest=$root/rust/parity/factory-status-voice-versions.json
if [[ $mode == --write ]]; then
    cp "$tmp" "$dest"
elif ! cmp -s "$tmp" "$dest"; then
    printf 'Generated Factory version metadata is stale. Run %s %q --write.\n' "${0##*/}" "$manifest" >&2
    exit 1
fi
