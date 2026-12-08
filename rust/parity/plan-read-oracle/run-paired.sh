#!/usr/bin/env bash
# Re-records both mounted-original HTTP fixtures from a fresh synthetic workspace.
# Usage: run-paired.sh SHIPPED_H2_DIR
# Writes recorded-http-local.json and recorded-http-sandbox.json next to this script.
set -euo pipefail
shipped=${1:?usage: run-paired.sh SHIPPED_H2_DIR}
here=$(cd "$(dirname "$0")" && pwd)
base=$(mktemp -d "${TMPDIR:-/tmp}/plan-read-http.XXXXXX")
trap 'rm -rf "$base"' EXIT
bash "$here/seed.sh" "$base/root"
for mode in local sandbox; do
	bun "$here/record-http.mjs" "$shipped" "$mode" "$base/root" "$here/recorded-http-$mode.json"
done
