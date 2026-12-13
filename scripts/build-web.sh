#!/usr/bin/env bash
set -euo pipefail

ui=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../rust/web" &&
  dx build --platform web --release --locked --json-output |
  jq -Rer 'fromjson? | .json? | fromjson? | .BuildsFinished.client.path // empty')
assets=$(jq -er '.assets[][] | .bundled_path' "$ui/../.manifest.json")
loader=$(grep -E '^scarlett-web-[[:alnum:]]+\.js$' <<<"$assets")
wasm=$(grep -E '^scarlett-web_bg-[[:alnum:]]+\.wasm$' <<<"$assets")
if ! grep -Fq "/assets/$loader" "$ui/index.html" ||
   ! grep -Fq "/assets/$wasm" "$ui/assets/$loader" ||
   grep -Fq './snippets/' "$ui/assets/$loader"; then
  printf 'Incomplete Dioxus bundle. Check esbuild and rebuild with a clean Dioxus output directory.\n' >&2
  exit 1
fi
while IFS= read -r asset; do
  if [[ "$asset" == */* || ! -f "$ui/assets/$asset" || ! -s "$ui/assets/$asset" ]]; then
    printf 'Missing or invalid bundled asset: %s\n' "$asset" >&2
    exit 1
  fi
done <<<"$assets"
if (($# == 0)); then
  printf '%s\n' "$ui"
  exit
fi
install -Dm644 "$ui/index.html" "$1/index.html"
while IFS= read -r asset; do
  install -Dm644 "$ui/assets/$asset" "$1/assets/$asset"
done <<<"$assets"
