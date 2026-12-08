#!/usr/bin/env bash
# The bundled model-reasoning registry is extracted from the locked @mastra/core package's
# dist/capabilities/*.json (reasoning per model) and dist/provider-registry.json (models per provider).
# An online original rewrites the installed capability files from a live refresh, so the bundled
# artifact must come from the locked tarball, never from an installed copy.
#
#   --check            the bundled artifact matches the locked package
#   --write            regenerate the bundled artifact from the locked package
#   --check-lab APP    APP's installed dist/capabilities are still the locked package's
set -euo pipefail
# Capability filenames are sorted in byte order, matching the JavaScript sort that produced the artifact.
export LC_ALL=C

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"
artifact="$script_dir/factory-model-reasoning-registry.json"
usage() { printf 'usage: %s --check|--write|--check-lab APP\n' "$0" >&2; exit 2; }
mode="${1:---check}"
[[ $mode == --check || $mode == --write || $mode == --check-lab ]] || usage

tarball="$repo_root/$(jq -er '.packages["node_modules/@mastra/core"].resolved | ltrimstr("file:")' "$repo_root/package-lock.json")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tar -xzf "$tarball" -C "$tmp" --wildcards package/package.json package/dist/provider-registry.json 'package/dist/capabilities/*.json'
capabilities="$tmp/package/dist/capabilities"

if [[ $mode == --check-lab ]]; then
  [[ -n ${2:-} ]] || usage
  installed="$2/node_modules/@mastra/core/dist/capabilities"
  if ! diff -rq "$capabilities" "$installed" >/dev/null; then
    printf '%s differs from the locked %s (rewritten by an online capability refresh?); reinstall @mastra/core from it\n' \
      "$installed" "${tarball##*/}" >&2
    exit 1
  fi
  printf 'verified %s\n' "$installed"
  exit 0
fi

version="$(jq -er 'select(.name == "@mastra/core") | .version' "$tmp/package/package.json")"
registry="$tmp/package/dist/provider-registry.json"
entries="$tmp/entries.jsonl"
: >"$entries"
for file in "$capabilities"/*.json; do
  name="${file##*/}"
  provider="${name%.json}"
  [[ $provider != *%* ]] || { printf 'percent-encoded capability filename is not supported: %s\n' "$name" >&2; exit 2; }
  jq -c --arg provider "$provider" --slurpfile registry "$registry" '
    select(.reasoning | type == "object")
    | { key: $provider,
        value: {
          models: (($registry[0].providers[$provider]) as $p
            | if $p != null and ($p.gateway == "models.dev" or $p.gateway == "netlify") then ($p.models // []) else [] end),
          reasoning: .reasoning } }
  ' "$file" >>"$entries"
done
jq -cs --arg version "$version" '{ version: $version, providers: (map({ (.key): .value }) | add // {}) }' \
  "$entries" >"$tmp/artifact.json"

if [[ $mode == --write ]]; then
  mv "$tmp/artifact.json" "$artifact"
  printf 'updated %s from %s\n' "${artifact##*/}" "${tarball##*/}"
  exit 0
fi

cmp -s "$tmp/artifact.json" "$artifact" || {
  printf '%s differs from %s\n' "${artifact##*/}" "${tarball##*/}" >&2
  exit 1
}
printf 'verified %s against %s\n' "${artifact##*/}" "${tarball##*/}"
