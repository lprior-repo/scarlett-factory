#!/usr/bin/env bash
# Bundled provider registries come from the locked @mastra/core package, never from an
# installed copy: an online original rewrites node_modules/@mastra/core/dist/provider-registry.json
# with a live models.dev refresh, which drifts with the network and the clock.
#
#   --check            bundled snapshots match the locked package
#   --write            regenerate bundled snapshots from the locked package
#   --check-lab APP    APP's installed provider registry is still the locked package's
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"
openrouter="$script_dir/factory-openrouter-provider-registry.json"
checksum="$openrouter.sha256"
registry="$script_dir/factory-mastra-provider-registry.json"
usage() { printf 'usage: %s --check|--write|--check-lab APP\n' "$0" >&2; exit 2; }
mode="${1:---check}"
[[ $mode == --check || $mode == --write || $mode == --check-lab ]] || usage

tarball="$repo_root/$(jq -er '.packages["node_modules/@mastra/core"].resolved | ltrimstr("file:")' "$repo_root/package-lock.json")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tar -xzOf "$tarball" package/dist/provider-registry.json >"$tmp/registry.json"

if [[ $mode == --check-lab ]]; then
  [[ -n ${2:-} ]] || usage
  installed="$2/node_modules/@mastra/core/dist/provider-registry.json"
  if ! cmp -s "$tmp/registry.json" "$installed"; then
    printf '%s differs from the locked %s (rewritten by an online gateway refresh?); restore it with:\n  tar -xzOf %q package/dist/provider-registry.json > %q\n' \
      "$installed" "${tarball##*/}" "$tarball" "$installed" >&2
    exit 1
  fi
  printf 'verified %s\n' "$installed"
  exit 0
fi

jq -e -cS '
  .providers.openrouter as $registry
  | if ($registry.models | type) == "array" and ($registry.modelReleaseDates | type) == "object"
    then {models: $registry.models, modelReleaseDates: $registry.modelReleaseDates}
    else error("providers.openrouter catalog shape changed")
    end
' "$tmp/registry.json" >"$tmp/openrouter.json"

if [[ $mode == --write ]]; then
  mv "$tmp/openrouter.json" "$openrouter"
  cp "$tmp/registry.json" "$registry"
  (cd -- "$script_dir" && sha256sum "${openrouter##*/}") >"$checksum"
  printf 'updated %s and %s from %s\n' "${openrouter##*/}" "${registry##*/}" "${tarball##*/}"
  exit 0
fi

status=0
cmp -s "$tmp/openrouter.json" "$openrouter" || { printf '%s differs from %s\n' "${openrouter##*/}" "${tarball##*/}" >&2; status=1; }
cmp -s "$tmp/registry.json" "$registry" || { printf '%s differs from %s\n' "${registry##*/}" "${tarball##*/}" >&2; status=1; }
(cd -- "$script_dir" && sha256sum --quiet -c "${checksum##*/}") || status=1
(( status == 0 )) && printf 'verified bundled provider registries against %s\n' "${tarball##*/}"
exit "$status"
