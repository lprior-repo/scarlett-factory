#!/usr/bin/env bash
# Compare the fifteen GitHub PAT recordings (GET/DELETE /web/github/pat) against the native candidate.
set -euo pipefail

if (($# != 2)); then
    printf 'usage: %s ORIGINAL_RECORDING_ROOT CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Refusing: exact disposable parity DB opt-in and URL are required.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Refusing: replay requires a network namespace with loopback as its only interface.\n' >&2
        exit 2
    fi
done </proc/net/dev

original_root=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
rust_anything=$(command -v rust-anything) || { printf 'Missing rust-anything CLI.\n' >&2; exit 2; }
rust_anything=$(realpath -e -- "$rust_anything")
# The CLI is a Node script; the clean replay PATH has no node, so the absolute node runs it.
node_bin=$(realpath -e -- "$(command -v node)") || { printf 'Missing node.\n' >&2; exit 2; }
for tool in curl jq realpath tail psql; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -d $original_root && -x $candidate ]] || {
    printf 'Original recordings must be a directory; candidate must be executable.\n' >&2
    exit 2
}

cases=(
  get-none get-default get-reviewer get-both get-empty-strings get-legacy-plaintext get-undecryptable
  delete-default-configured delete-default-none delete-default-legacy-plaintext
  delete-reviewer-both delete-reviewer-default-only delete-invalid-kind delete-empty-kind delete-undecryptable
)
for case_name in "${cases[@]}"; do
    name=$case_name
    [[ -s $original_root/$name/rust/app-cases/http/$name.toml ]] || {
        printf 'Missing original recording for %s.\n' "$name" >&2
        exit 2
    }
done

work=$(mktemp -d "${TMPDIR:-/tmp}/github-pat-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp" "$work/bin"
# This is the only PATH given to app replay: tools are whitelisted and Node is absent.
for tool in curl psql sh; do
    tool_path=$(command -v "$tool")
    ln -s -- "$tool_path" "$work/bin/$tool"
done
if PATH="$work/bin" command -v node >/dev/null 2>&1; then
    printf 'Refusing: replay PATH unexpectedly contains Node.\n' >&2
    exit 2
fi
native_wrapper=$work/run-native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native_wrapper"
chmod +x "$native_wrapper"

count=0
for case_name in "${cases[@]}"; do
    name=$case_name
    source="$original_root/$name"
    staged="$work/$name"
    mkdir -p -- "$staged"
    cp -a -- "$source/rust" "$staged/"
    clean=(env -i "PATH=$work/bin" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
        HOST=127.0.0.1 PORT=4203 "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=github-pat-native-replay)
    report=$work/$name.replay.json
    if ! "${clean[@]}" "$node_bin" "$rust_anything" app replay "$staged" --build "$native_wrapper" --json >"$report"; then
        cat "$report" >&2
        exit 1
    fi
    jq -e '.total == 1 and .passed == 1 and .fallback.cases == 0' "$report" >/dev/null || {
        cat "$report" >&2
        printf 'Native replay mismatch or bridge fallback for %s.\n' "$name" >&2
        exit 1
    }
    # Stored secret envelopes must never appear in a recorded HTTP response body.
    if grep -RFq -- 'factory-secret:v1' "$source/rust/app-cases/http"; then
        printf 'Stored secret envelope leaked into recorded response for %s.\n' "$name" >&2
        exit 1
    fi
    count=$((count + 1))
    printf 'PASS %s passed=1 fallback=0\n' "$name"
done
[[ $count == "${#cases[@]}" ]] || { printf 'Expected %s GitHub PAT cases, got %s.\n' "${#cases[@]}" "$count" >&2; exit 1; }
printf 'PASS: %s original GitHub PAT recordings matched the native candidate with no bridge fallback. %s\n' \
    "$count" "$work"
