#!/usr/bin/env bash
# Record Scarlett's GitHub PAT status/clear routes (run inside run-all-replays.sh's bwrap namespace) (GET and DELETE /web/github/pat) against the
# disposable parity database. Each case seeds its own `integration_settings` row state with
# `--db-reset`; the envelopes are produced by the original's own encryptor with the synthetic key.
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
for tool in ss curl jq realpath npm psql; do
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

# Seeds are the original's stored shapes: `config` is a JSON string holding the v1 envelope for
# encrypted rows; legacy plaintext is a JSON object; garbage is a string that cannot decrypt.
env_default='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiJEX1oyc0hjT1ZYNTEwRWxBIiwiY2lwaGVydGV4dCI6ImM0bzMwMDhnMDJCX05ZNll2OEVrR2pRQ01odWQwcmdLWnhIbGloalciLCJ0YWciOiJGa190alBfTlByalJsTGhLQlhoZUFnIn0'
env_reviewer='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiJna2ZQX1NLLVFteS03LWY0IiwiY2lwaGVydGV4dCI6IlZVcE03Xy05Z1hPODJIbDJMRHdkLUs1UVVMQTYwbFd1WGduUkhDRC1RQ0I1bzJYMlUwaXpSZyIsInRhZyI6InRUbi1BT2MzSG40RUhYLUN3QkpGT2cifQ'
env_both='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiJEWWJlOGZPMnNNVzcxcXEwIiwiY2lwaGVydGV4dCI6Ik14TlcyYVRMVVRlWWdyaFVqeEhvTHExZHltcEtnck9sQXFPZ3JCc0ZRajZLT01zbTJzdERaTkRYTUMyZVVxYUxXd0ZxOEF2cHc0ZHVrUVg0SGtJN1hodWNxMnlDIiwidGFnIjoielFCSG1ZSzJCXzBMNnp2VEhLT3ViQSJ9'
env_empty='mastra:factory-secret:v1:eyJrZXlJZCI6InYxIiwiaXYiOiItaWFvVGtLRU43d0t5QzJDIiwiY2lwaGVydGV4dCI6InZXcG9EWEZXa01zbU9YV3ZGSFdiandNdUp4YnhFdVBaNEtmViIsInRhZyI6IjVMdHhiOGtXemx2czRyVWJqbTR3VncifQ'

# Each case: name | seed | method | request path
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

for entry in "${cases[@]}"; do
  IFS='|' read -r name seed method path <<<"$entry"
  sql_file="$out/$name.seed.sql"
  seed_sql "$seed" >"$sql_file"
  input="$out/$name-inputs.jsonl"
  jq -nc --arg name "$name" --arg method "$method" --arg path "$path" \
    '{name:$name,method:$method,path:$path}' >"$input"
  recording="$out/$name"
  mkdir -p -- "$recording"
  reset="psql '$expected_db' -Xq -v ON_ERROR_STOP=1 -f '$sql_file'"
  clean=(env -i "PATH=$PATH" "HOME=$out/home" "TMPDIR=$out/tmp" LANG=C.UTF-8 TZ=UTC
    "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token FACTORY_STATE_SECRET=github-pat-private-oracle PORT=4203 HOST=127.0.0.1)
  "${clean[@]}" "$recorder" app record "$recording" --name "$name" --http --no-traps \
    --port 4203 --inputs "$input" --ready 'GET /health' --timeout 180 --db-reset "$reset" --json \
    -- npm --prefix "$lab" run dev >"$recording/$name.record.json" || {
      cat "$recording/$name.record.json" >&2
      exit 1
    }
  jq -e '.cases == 1 and (.recorded | length == 1)' "$recording/$name.record.json" >/dev/null || {
    cat "$recording/$name.record.json" >&2
    echo "Recorder did not preserve the single original response for $name." >&2
    exit 1
  }
  dir=$(jq -er '.dir' "$recording/$name.record.json")
  status=$(awk '/^status = / {print $3}' "$dir/$name.toml")
  printf 'RECORDED %s status=%s\n' "$name" "$status"
done
printf 'PASS: %s original GitHub PAT recordings; recording %s\n' "${#cases[@]}" "$out"
