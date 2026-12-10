#!/usr/bin/env bash
# Compare the three pinned GitHub integration-readiness recordings against the native candidate.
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
for tool in jq realpath ss psql; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -d $original_root && -x $candidate && -s $original_root/integration-tables.sql ]] || {
    printf 'Original recording root must hold integration-tables.sql; candidate must be executable.\n' >&2
    exit 2
}
if ss -Hln 'sport = :4206' | grep -q .; then
    printf 'Refusing: TCP port 4206 is already occupied.\n' >&2
    exit 2
fi

restore_db() {
    psql "$expected_db" -qc 'truncate integration_settings, integration_connections;' >/dev/null
    psql "$expected_db" -q -f "$original_root/integration-tables.sql" >/dev/null
}
trap restore_db EXIT

work=$(mktemp -d "${TMPDIR:-/tmp}/integration-readiness-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp" "$work/bin"
native_wrapper=$work/run-native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native_wrapper"
chmod +x "$native_wrapper"

expected_status() {
    case $1 in
        healthy) printf '200\n' ;;
        mismatch|corrupt) printf '503\n' ;;
        *) return 2 ;;
    esac
}

count=0
for variant in healthy mismatch corrupt; do
    name="github-status-$variant"
    source="$original_root/$name"
    case_toml="$source/rust/app-cases/http/$name.toml"
    [[ -s $case_toml && -s $source/rust/app-cases/rust-anything.json && -s $original_root/$name.seed.json ]] || {
        printf 'Missing original recording for %s.\n' "$name" >&2
        exit 2
    }
    expected=$(expected_status "$variant")
    status=$(awk '/^status = / {print $3}' "$case_toml")
    [[ $status == "$expected" ]] || {
        printf 'Unexpected original status for %s: %s (expected %s).\n' "$name" "$status" "$expected" >&2
        exit 1
    }
    jq -e 'type == "object"' "$source/rust/app-cases/http/$name.body" >/dev/null 2>&1 || {
        printf 'Original response for %s is not a JSON object.\n' "$name" >&2
        exit 1
    }

    restore_db
    seeded=$(<"$original_root/$name.seed.json")
    psql "$expected_db" -qc "delete from integration_settings where integration_id='github';" \
        -c "insert into integration_settings (id,integration_id,org_id,user_id,config,created_at,updated_at) values (gen_random_uuid(),'github','local','local','$seeded'::jsonb,now(),now());" >/dev/null

    staged="$work/$name"
    mkdir -p -- "$staged"
    cp -a -- "$source/rust" "$staged/"
    report=$work/$name.replay.json
    clean=(env -i "PATH=$work/bin" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
        HOST=127.0.0.1 PORT=4206 "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=integration-readiness-native-replay GITHUB_ACCESS_TOKEN=synthetic-github-token)
    if ! "${clean[@]}" "$node_bin" "$rust_anything" app replay "$staged" --build "$native_wrapper" --json >"$report"; then
        cat "$report" >&2
        exit 1
    fi
    jq -e '.total == 1 and .passed == 1 and .fallback.cases == 0' "$report" >/dev/null || {
        cat "$report" >&2
        printf 'Native replay mismatch or bridge fallback for %s.\n' "$name" >&2
        exit 1
    }
    count=$((count + 1))
    printf 'PASS %s status=%s fallback=0\n' "$name" "$expected"
done
[[ $count == 3 ]] || { printf 'Expected 3 GitHub integration-readiness cases, got %s.\n' "$count" >&2; exit 1; }
restore_db
trap - EXIT
printf 'PASS: %s original GitHub integration-readiness recordings matched the native candidate with no bridge fallback. %s\n' \
    "$count" "$work"
