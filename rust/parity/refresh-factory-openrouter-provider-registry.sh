#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"
snapshot="$script_dir/factory-openrouter-provider-registry.json"
checksum="$snapshot.sha256"
mode="${1:---check}"
source_file="${2:-${MASTRA_CORE_PROVIDER_REGISTRY:-$repo_root/node_modules/@mastra/core/dist/provider-registry.json}}"

if [[ "$mode" != "--check" && "$mode" != "--write" ]]; then
  printf 'usage: %s [--check|--write] [provider-registry.json]\n' "$0" >&2
  exit 2
fi
if [[ ! -f "$source_file" ]]; then
  printf 'provider registry not found: %s\n' "$source_file" >&2
  exit 2
fi

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT
jq -e -cS '
  .providers.openrouter as $registry
  | if ($registry.models | type) == "array" and ($registry.modelReleaseDates | type) == "object"
    then {models: $registry.models, modelReleaseDates: $registry.modelReleaseDates}
    else error("providers.openrouter catalog shape changed")
    end
' "$source_file" > "$tmp"

if [[ "$mode" == "--write" ]]; then
  mv "$tmp" "$snapshot"
  sha256sum "$snapshot" > "$checksum"
  printf 'updated %s\n' "$snapshot"
  cat "$checksum"
  exit 0
fi

if ! cmp -s "$tmp" "$snapshot"; then
  printf 'bundled OpenRouter snapshot differs from %s\n' "$source_file" >&2
  sha256sum "$tmp" "$snapshot" >&2
  exit 1
fi
actual="$(sha256sum "$snapshot" | awk '{print $1}')"
expected="$(awk 'NR == 1 {print $1}' "$checksum")"
if [[ "$actual" != "$expected" ]]; then
  printf 'bundled OpenRouter snapshot sha256 mismatch: expected %s, got %s\n' "$expected" "$actual" >&2
  exit 1
fi
printf 'verified %s (%s)\n' "$snapshot" "$actual"
