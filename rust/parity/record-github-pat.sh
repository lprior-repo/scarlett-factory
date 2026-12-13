#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
  echo "usage: $0 ISOLATED_LAB RECORDER" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  echo 'Refusing: exact disposable parity DB opt-in and URL are required.' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    echo 'Refusing: recorder must run in a namespace with loopback as its only interface.' >&2
    exit 2
  fi
done </proc/net/dev
for tool in ss curl jq realpath npm psql setsid; do
  command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
out=$(mktemp -d "$lab/github-pat-oracle.XXXXXX")
original_config="$lab/src/mastra/index.ts"
[[ -f $original_config ]] || { echo "Missing original Scarlett config: $original_config" >&2; exit 2; }
grep -Fq 'auth: new LocalFactoryAuth()' "$original_config" || {
  echo 'Refusing: original source no longer configures Scarlett LocalFactoryAuth.' >&2; exit 2;
}
grep -Fq "primary: { id: 'v1', key: Buffer.from(requiredEnv('FACTORY_CREDENTIAL_ENCRYPTION_KEY'), 'base64') }" "$original_config" || {
  echo 'Refusing: original source no longer keys secrets with FACTORY_CREDENTIAL_ENCRYPTION_KEY v1.' >&2; exit 2;
}
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2;
  }
done
for port in 4203; do
  if ss -Hln "sport = :$port" | grep -q .; then
    echo "Refusing: TCP port $port is already occupied." >&2; exit 2
  fi
done
[[ -x $recorder ]] || { echo 'Recorder must be executable.' >&2; exit 2; }
mkdir -p -- "$out/home" "$out/tmp"

env_default='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiJEX1oyc0hjT1ZYNTEwRWxBIiwiY2lwaGVydGV4dCI6ImM0bzMwMDhnMDJCX05ZNll2OEVrR2pRQ01odWQwcmdLWnhIbGloalciLCJ0YWciOiJGa190alBfTlByalJsTGhLQlhoZUFnIn0'
env_reviewer='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiJna2ZQX1NLLVFteS03LWY0IiwiY2lwaGVydGV4dCI6IlZVcE03Xy05Z1hPODJIbDJMRHdkLUs1UVVMQTYwbFd1WGduUkhDRC1RQ0I1bzJYMlUwaXpSZyIsInRhZyI6InRUbi1BT2MzSG40RUhYLUN3QkpGT2cifQ'
env_both='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiJEWWJlOGZPMnNNVzcxcXEwIiwiY2lwaGVydGV4dCI6Ik14TlcyYVRMVVRlWWdyaFVqeEhvTHExZHltcEtnck9sQXFPZ3JCc0ZRajZLT01zbTJzdERaTkRYTUMyZVVxYUxXd0ZxOEF2cHc0ZHVrUVg0SGtJN1hodWNxMnlDIiwidGFnIjoielFCSG1ZSzJCXzBMNnp2VEhLT3ViQSJ9'
env_empty='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiItaWFvVGtLRU43d0t5QzJDIiwiY2lwaGVydGV4dCI6InZXcG9EWEZXa01zbU9YV3ZGSFdiandNdUp4YnhFdVBaNEtmViIsInRhZyI6IjVMdHhiOGtXemx2czRyVWJqbTR3VncifQ'

cases=(
  "get-none|none|GET|/web/github/pat"
  "get-default|pat|GET|/web/github/pat"
  "get-reviewer|reviewer|GET|/web/github/pat"
  "get-both|both|GET|/web/github/pat"
  "get-empty-strings|empty|GET|/web/github/pat"
  "get-legacy-plaintext|legacy|GET|/web/github/pat"
  "get-undecryptable|garbage|GET|/web/github/pat"
  "delete-default-configured|both|DELETE|/web/github/pat"
  "delete-default-none|none|DELETE|/web/github/pat"
  "delete-default-legacy-plaintext|legacy|DELETE|/web/github/pat"
  "delete-reviewer-both|both|DELETE|/web/github/pat?kind=reviewer"
  "delete-reviewer-default-only|pat|DELETE|/web/github/pat?kind=reviewer"
  "delete-invalid-kind|both|DELETE|/web/github/pat?kind=bogus"
  "delete-empty-kind|both|DELETE|/web/github/pat?kind="
  "delete-undecryptable|garbage|DELETE|/web/github/pat"
)

seed_sql() {
  local row="INSERT INTO integration_settings (id, integration_id, org_id, user_id, config, created_at, updated_at) VALUES (gen_random_uuid(), 'github', 'local', '__github_org_settings__', "
  local tail=", now(), now());"
  case $1 in
    none) printf '%s\n' "DELETE FROM integration_settings;" ;;
    pat) printf '%s\n' "DELETE FROM integration_settings;" "${row}'\"${env_default}\"'::jsonb${tail}" ;;
    reviewer) printf '%s\n' "DELETE FROM integration_settings;" "${row}'\"${env_reviewer}\"'::jsonb${tail}" ;;
    both) printf '%s\n' "DELETE FROM integration_settings;" "${row}'\"${env_both}\"'::jsonb${tail}" ;;
    empty) printf '%s\n' "DELETE FROM integration_settings;" "${row}'\"${env_empty}\"'::jsonb${tail}" ;;
    legacy) printf '%s\n' "DELETE FROM integration_settings;" "${row}'{\"pat\":\"synthetic-legacy-pat\"}'::jsonb${tail}" ;;
    garbage) printf '%s\n' "DELETE FROM integration_settings;" "${row}'\"mastra:factory-secret:v1:not-a-valid-envelope\"'::jsonb${tail}" ;;
    *) return 2 ;;
  esac
}

post_out="$out/post-cases"
mkdir -p -- "$post_out/home" "$post_out/tmp"
clean=(env -i "PATH=$PATH" "HOME=$post_out/home" "TMPDIR=$post_out/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token FACTORY_STATE_SECRET=github-pat-private-oracle PORT=4203 HOST=127.0.0.1)
setsid "${clean[@]}" npm --prefix "$lab" run dev >"$post_out/original.log" 2>&1 &
server_pid=$!
stop_post_server() {
  kill -TERM -- "-$server_pid" 2>/dev/null || true
  wait "$server_pid" 2>/dev/null || true
}
trap stop_post_server EXIT
base=http://127.0.0.1:4203
ready=false
for ((attempt = 0; attempt < 240; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then ready=true; break; fi
  kill -0 "$server_pid" 2>/dev/null || break
  sleep .25
done
if [[ $ready != true ]]; then cat "$post_out/original.log" >&2; exit 1; fi
record_request() {
  local name=$1 seed=$2 method=$3 path=$4 body=${5:-} dir="$out/$1"
  mkdir -p -- "$dir"
  seed_sql "$seed" >"$dir/seed.sql"
  psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$dir/seed.sql"
  printf '%s\n' "$method $path" >"$dir/request"
  printf '%s' "$body" >"$dir/request.body"
  if [[ -n $body ]]; then
    curl --noproxy '*' -sS --max-time 15 -X "$method" -H 'content-type: application/json' --data-binary "$body" \
      -o "$dir/response.body" -w '%{http_code}' "$base$path" >"$dir/status"
  else
    curl --noproxy '*' -sS --max-time 15 -X "$method" -o "$dir/response.body" -w '%{http_code}' "$base$path" >"$dir/status"
  fi
  printf 'RECORDED %s status=%s\n' "$name" "$(cat "$dir/status")"
}
for entry in "${cases[@]}"; do
  IFS='|' read -r name seed method path <<<"$entry"
  record_request "$name" "$seed" "$method" "$path"
done
long_token=$(printf '%0501d' 0 | tr '0' x)
post_cases=(
  'null-body|null'
  'invalid-json|{"token":'
  'invalid-kind|{"kind":"bogus","token":"synthetic-invalid-kind"}'
  'whitespace|{"token":"synthetic whitespace"}'
  "too-long|$(jq -cn --arg token "$long_token" '{token:$token}')"
  'missing-token|{"kind":"default"}'
  'null-kind|{"kind":null,"token":"synthetic-null-kind"}'
  'trim-whitespace|{"token":"  synthetic-trim-token  "}'
)
record_post() {
  local case_name=$1 method=$2 path=$3 body=$4 reset=${5:-yes} dir="$post_out/$1"
  mkdir -p -- "$dir"
  if [[ $reset == yes ]]; then
    printf '%s\n' 'DELETE FROM integration_settings;' >"$dir/seed.sql"
    psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$dir/seed.sql"
  fi
  printf '%s\n' "$method $path" >"$dir/request"
  printf '%s' "$body" >"$dir/request.body"
  if [[ -n $body ]]; then
    curl --noproxy '*' -sS --max-time 15 -X "$method" -H 'content-type: application/json' --data-binary "$body" \
      -o "$dir/response.body" -w '%{http_code}' "$base$path" >"$dir/status"
  else
    curl --noproxy '*' -sS --max-time 15 -X "$method" -o "$dir/response.body" -w '%{http_code}' "$base$path" >"$dir/status"
  fi
  local secret config
  secret=$(jq -r 'try (.token // "") catch ""' <<<"$body" 2>/dev/null || true)
  secret=${secret#"${secret%%[![:space:]]*}"}
  secret=${secret%"${secret##*[![:space:]]}"}
  config=$(psql "$expected_db" -XqAt -v ON_ERROR_STOP=1 -c \
    "SELECT COALESCE((SELECT config FROM integration_settings WHERE integration_id='github' AND org_id='local' AND user_id='__github_org_settings__' ORDER BY created_at DESC LIMIT 1), '{}'::jsonb)::text;")
  jq -cn --argjson config "$config" --arg secret "$secret" '
    {encrypted:(($config|type) == "string" and ($config|startswith("mastra:factory-secret:v1:"))),
     plaintextAbsent:($secret == "" or (($config|tojson|contains($secret))|not))}' \
    >"$dir/storage.json"
  jq -e --arg code "$(cat "$dir/status")" --arg method "$method" '.plaintextAbsent and ($method != "POST" or $code != "200" or .encrypted)' "$dir/storage.json" >/dev/null
  [[ -z $secret || $(cat "$dir/response.body") != *"$secret"* ]] || { echo "Plaintext GitHub token leaked in $case_name." >&2; return 1; }
}
for entry in "${post_cases[@]}"; do
  IFS='|' read -r name body <<<"$entry"
  record_post "$name" POST /web/github/pat "$body"
  record_post "$name-followup" GET /web/github/pat '' no
done
psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -c 'DELETE FROM integration_settings;'
record_post default-lifecycle-create POST /web/github/pat '{"token":"synthetic-default-created"}'
record_post default-lifecycle-read GET /web/github/pat '' no
record_post default-lifecycle-update POST /web/github/pat '{"kind":"default","token":"synthetic-default-updated"}' no
record_post default-lifecycle-read-updated GET /web/github/pat '' no
record_post default-lifecycle-clear DELETE /web/github/pat '' no
record_post default-lifecycle-read-cleared GET /web/github/pat '' no
mkdir -p -- "$post_out/reviewer-lifecycle-create"
seed_sql pat >"$post_out/reviewer-lifecycle-create/seed.sql"
psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$post_out/reviewer-lifecycle-create/seed.sql"
record_post reviewer-lifecycle-create POST /web/github/pat '{"kind":"reviewer","token":"synthetic-reviewer-created"}' no
record_post reviewer-lifecycle-read GET /web/github/pat '' no
record_post reviewer-lifecycle-update POST /web/github/pat '{"kind":"reviewer","token":"synthetic-reviewer-updated"}' no
record_post reviewer-lifecycle-read-updated GET /web/github/pat '' no
record_post reviewer-lifecycle-clear DELETE '/web/github/pat?kind=reviewer' '' no
record_post reviewer-lifecycle-read-cleared GET /web/github/pat '' no
stop_post_server
trap - EXIT
printf 'PASS: %s original GitHub PAT recordings; POST captures %s; recording %s\n' "${#cases[@]}" "$post_out" "$out"
