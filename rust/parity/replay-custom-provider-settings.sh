#!/usr/bin/env bash
# Run in a loopback-only namespace against a fresh disposable Scarlett DB.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The settings replay requires the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
lab=$(realpath -e -- "$1")
output=$(realpath -e -- "$2")
recorder=$(realpath -e -- "$3")
candidate=$(realpath -e -- "$4")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
        printf 'The original lab must not contain a runtime env file.\n' >&2
        exit 2
    }
done
root=$(mktemp -d "$output/custom-provider-settings.XXXXXX")
mkdir -p "$root/home" "$root/empty" "$root/populated"
printf 'Custom provider settings replay: %s\n' "$root"
port=4153
base=http://127.0.0.1:$port
settings_path=/web/config/custom-providers
clean_env=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    FACTORY_STATE_SECRET=scarlett-provider-settings)
original_env=("${clean_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false)
printf '#!/bin/bash\nexport PATH=/no-node SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$root/run-native"
chmod +x "$root/run-native"
cat > "$root/inputs.jsonl" <<'JSON'
{"name":"settings","method":"GET","path":"/web/config/custom-providers","headers":{"accept":"application/json"}}
{"name":"save-remote-origin","method":"POST","path":"/web/config/custom-providers","headers":{"origin":"http://evil.example","content-type":"application/json"},"body":"{\"name\":\"Remote Save\",\"url\":\"https://fixture.example.invalid/v1\",\"models\":[\"remote\"],\"check\":false}"}
{"name":"remove-undecodable-id","method":"DELETE","path":"/web/config/custom-providers/%FF"}
{"name":"post-provider-id-not-check","method":"POST","path":"/web/config/custom-providers/remote-save","headers":{"content-type":"application/json"},"body":"{}"}
{"name":"post-encoded-check-path","method":"POST","path":"/web/config/custom-providers/ch%65ck","headers":{"content-type":"application/json"},"body":"{}"}
JSON
record() {
    local dir=$root/$1
    "${original_env[@]}" "$recorder" app record "$dir" --name custom-provider-settings --http --no-traps \
        --port "$port" --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 32 --json \
        -- npm --prefix "$lab" run dev > "$dir/record.json"
    "${clean_env[@]}" "$recorder" app replay "$dir" --build "$root/run-native" --json > "$dir/replay.json" || {
        jq . "$dir/replay.json" >&2
        return 1
    }
    jq -e '.total == 5 and .passed == 5 and .fallback.cases == 0' "$dir/replay.json"
}
record empty
jq -e '. == {providers:[]}' "$root/empty/rust/app-cases/http/settings.body"

"${original_env[@]}" setsid npm --prefix "$lab" run dev > "$root/original-seed.log" 2>&1 &
server=$!
stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
}
trap stop EXIT
ready=false
for ((attempt=0; attempt<150; attempt++)); do
    if curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then ready=true; break; fi
    kill -0 "$server" 2>/dev/null || break
    sleep .2
done
if [[ $ready != true ]]; then tail -n 60 "$root/original-seed.log" >&2; exit 1; fi
save() {
    curl -q --noproxy '*' -fsS --max-time 5 -H 'Content-Type: application/json' -H "Origin: $base" \
        --data-binary "$1" "$base$settings_path" | jq -e '.ok == true' >/dev/null
}
save '{"name":"Zeta","scope":"user","url":"https://fixture.example.invalid/v1","models":["z"],"check":false}'
save '{"name":"Alpha","scope":"user","url":"https://fixture.example.invalid/v1","models":["a","b"],"apiKey":"synthetic-provider-key","authScheme":"x-api-key","headers":[{"name":"X-Tag","secret":false,"value":"public-tag"},{"name":"X-Custom-Token","value":"synthetic-secret-header"}],"check":false}'
save '{"name":"Alpha","scope":"org","url":"https://fixture.example.invalid/v2","models":["shared"],"check":false}'
stop
trap - EXIT

"${clean_env[@]}" psql -Xq -v ON_ERROR_STOP=1 "$expected_db" <<'SQL'
INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('81200000-0000-4000-8000-000000000001', 'local', 'another-member', 'another-member',
        'hidden-member', 'Hidden Member', 'https://fixture.example.invalid', '["invisible"]', now(), now());
INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('81200000-0000-4000-8000-000000000002', 'another-org', 'local', 'hidden-org',
        'Hidden Org', 'https://fixture.example.invalid', '["invisible"]', now(), now());
UPDATE custom_providers SET last_check = '{"at":"2026-01-01T00:00:00.000Z","ok":false,"message":"Synthetic check"}'
WHERE org_id = 'local' AND provider_id = 'alpha';
SQL
record populated
jq -e '.providers as [$alpha, $zeta, $org]
    | [.providers[] | [.id, .scope]] == [["alpha","user"],["zeta","user"],["alpha","org"]]
    and ($alpha.hasApiKey and $alpha.authScheme == "x-api-key" and $alpha.models == ["a","b"])
    and $alpha.headers == [{name:"X-Tag",secret:false,value:"public-tag"},{name:"X-Custom-Token",secret:true}]
    and ([$zeta, $org] | all(.hasApiKey == false and .authScheme == "bearer" and .headers == []))
    and $org.lastCheck == {at:"2026-01-01T00:00:00.000Z",ok:false,message:"Synthetic check"}
    and ([.. | strings] | all(. != "synthetic-provider-key" and . != "synthetic-secret-header"))' \
    "$root/populated/rust/app-cases/http/settings.body"
