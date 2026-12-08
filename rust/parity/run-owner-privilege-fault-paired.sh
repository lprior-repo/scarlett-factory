#!/usr/bin/env bash
# Runs the owner-transfer privilege-fault phases against the private original Mastra app and against the native binary,
# each in its own disposable PostgreSQL lab with the same fixtures, then diffs the normalized transcripts.
# Usage: SCARLETT_PARITY_PG_PORT=N SCARLETT_PARITY_NODE_BIN=DIR SCARLETT_PARITY_OUT=DIR run-owner-privilege-fault-paired.sh ORIGINAL_APP NATIVE_BINARY
set -uo pipefail

app=$(realpath -e -- "${1:?usage: $0 ORIGINAL_APP NATIVE_BINARY}")
bin=$(realpath -e -- "${2:?usage: $0 ORIGINAL_APP NATIVE_BINARY}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
harness="$root/run-owner-privilege-fault-harness.sh"
out=${SCARLETT_PARITY_OUT:?set SCARLETT_PARITY_OUT to an evidence directory}
mkdir -p "$out"

SCARLETT_PARITY_ORIGINAL_APP="$app" "$harness" "$bin" >"$out/original.raw" 2>"$out/original.err"
rc_original=$?
env -u SCARLETT_PARITY_ORIGINAL_APP "$harness" "$bin" >"$out/native.raw" 2>"$out/native.err"
rc_native=$?

# Strip the PostgreSQL log timestamp prefix and HTTP Date headers, which differ on every run.
normalize() {
  sed -E -e 's/^[0-9-]+ [0-9:.]+ [^ ]+ user=/user=/' -e 's/^[Dd]ate: .*/Date: <time>/' "$1"
}
normalize "$out/original.raw" >"$out/original.txt"
normalize "$out/native.raw" >"$out/native.txt"

printf 'original rc=%s (%s lines)\nnative   rc=%s (%s lines)\n' \
  "$rc_original" "$(wc -l <"$out/original.txt")" "$rc_native" "$(wc -l <"$out/native.txt")"
if diff -u "$out/original.txt" "$out/native.txt" >"$out/transcript.diff"; then
  echo "transcripts identical"
else
  echo "transcripts differ: $out/transcript.diff"
fi
[[ $rc_original == 0 && $rc_native == 0 ]]
