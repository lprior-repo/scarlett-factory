#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  exec bash "$root/capture-web-provider-key.sh" "$@"
fi
exec bash "$root/capture-controller-lab.sh" web-config-providers "$@"
