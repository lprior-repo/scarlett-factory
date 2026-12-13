#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../rust/web"
ui=$(dx build --platform web --release --locked --json-output |
  jq -Rer 'fromjson? | .json? | fromjson? | .BuildsFinished.client.path // empty')
test -s "$ui/index.html"
printf '%s\n' "$ui"
