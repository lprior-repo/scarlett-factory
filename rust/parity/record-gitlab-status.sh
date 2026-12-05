#!/usr/bin/env bash
# Record Scarlett's GitLab status behavior against synthetic loopback responses only.
set -euo pipefail

if (($# != 3)); then
  echo "usage: $0 ISOLATED_LAB RECORDER GITLAB_STATUS_FIXTURE" >&2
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
for tool in ss curl jq realpath npm; do
  command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
fixture=$(realpath -e -- "$3")
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
original_config="$lab/src/mastra/index.ts"
gitlab_api="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/api.js"
[[ -f $original_config ]] || { echo "Missing original Scarlett config: $original_config" >&2; exit 2; }
# Scarlett signs requests from this loopback-only server in as its one local admin.
# This oracle deliberately records the real status route, not a generic auth probe.
grep -Fq 'auth: new LocalFactoryAuth()' "$original_config" || {
  echo 'Refusing: original source no longer configures Scarlett LocalFactoryAuth.' >&2; exit 2;
}
grep -Fq 'process.env.GITLAB_ACCESS_TOKEN?.trim()' "$original_config" || {
  echo 'Refusing: original source no longer reads GITLAB_ACCESS_TOKEN.' >&2; exit 2;
}
grep -Fq "process.env.GITLAB_ACCESS_TOKEN_TYPE === 'group' ? 'group' : 'personal'" "$original_config" || {
  echo 'Refusing: original source no longer maps GITLAB_ACCESS_TOKEN_TYPE to group/personal.' >&2; exit 2;
}
grep -Fq 'process.env.GITLAB_BASE_URL' "$original_config" || {
  echo 'Refusing: original source no longer reads GITLAB_BASE_URL.' >&2; exit 2;
}
[[ -f $gitlab_api ]] || { echo "Missing pinned GitLab SDK source: $gitlab_api" >&2; exit 2; }
grep -Fq '"private-token": direct.accessToken' "$gitlab_api" || {
  echo 'Refusing: pinned GitLab SDK no longer sends the expected private-token header spelling.' >&2; exit 2;
}
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2;
  }
done
for port in 4128 43933; do
  if ss -Hln "sport = :$port" | grep -q .; then
    echo "Refusing: TCP port $port is already occupied." >&2; exit 2
  fi
done
[[ -x $recorder && -x $fixture ]] || { echo 'Recorder and fixture must be executable.' >&2; exit 2; }

recording=$(mktemp -d "$lab/gitlab-status-oracle.XXXXXX")
mkdir -p "$recording/home" "$recording/tmp"
token=synthetic-gitlab-token
clean=(env -i "PATH=$PATH" "HOME=$recording/home" "TMPDIR=$recording/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=gitlab-status-private-oracle PORT=4128 HOST=127.0.0.1)
fixture_log="$recording/gitlab-fixture.jsonl"
: >"$fixture_log"
env -i PATH="$PATH" HOME="$recording/home" "$fixture" "$fixture_log" >"$recording/fixture.stdout" 2>"$recording/fixture.stderr" &
fixture_pid=$!
stop_processes() {
  if [[ -n ${fixture_pid:-} ]]; then
    kill -TERM "$fixture_pid" 2>/dev/null || true
    wait "$fixture_pid" 2>/dev/null || true
    fixture_pid=
  fi
}
trap stop_processes EXIT
for ((attempt = 0; attempt < 100; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43933/health >/dev/null 2>&1; then break; fi
  kill -0 "$fixture_pid" || { cat "$recording/fixture.stderr" >&2; exit 1; }
  sleep .1
done
curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:43933/health >/dev/null || {
  echo 'GitLab status fixture did not become ready.' >&2; exit 1;
}

profiles=(success no-content unauthorized forbidden upstream-failure malformed-json)
# Cover both accepted token modes against every pinned response profile. The
# original's source maps the exact GITLAB_ACCESS_TOKEN_TYPE env value to the SDK.
for profile in "${profiles[@]}"; do
  for token_type in personal group; do
    name="gitlab-status-$profile-$token_type"
    base_url="http://127.0.0.1:43933/$profile"
    input="$recording/$name-inputs.jsonl"
    jq -nc --arg name "$name" \
      '{name:$name,method:"GET",path:"/web/gitlab/status"}' >"$input"
    # Each profile gets a fresh original process because integration configuration
    # (including its base URL and token type) is read during Scarlett startup.
    mkdir -- "$recording/$name"
    "${clean[@]}" "GITLAB_ACCESS_TOKEN=$token" "GITLAB_ACCESS_TOKEN_TYPE=$token_type" "GITLAB_BASE_URL=$base_url" \
      "$recorder" app record "$recording/$name" --name "$name" --http --no-traps \
        --port 4128 --inputs "$input" --ready 'GET /health' --ready-timeout 30 --json \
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
    body="$dir/$name.body"
    case $profile in
      success|no-content)
        [[ $status == 200 ]]
        jq -e '. == {enabled:true,configured:true,mode:"direct",accounts:["127.0.0.1:43933"],
                      reauthRequired:false,reason:"ready"}' "$body" >/dev/null
        ;;
      unauthorized|forbidden)
        [[ $status == 409 ]]
        jq -e '.error == "gitlab_auth_failed" and (.message | type == "string")' "$body" >/dev/null
        ;;
      upstream-failure|malformed-json)
        [[ $status == 502 ]]
        jq -e '.error == "gitlab_fetch_failed" and (.message | type == "string")' "$body" >/dev/null
        ;;
    esac
    if grep -Fq -- "$token" "$body"; then
      echo "Synthetic credential leaked in $name." >&2
      exit 1
    fi
    jq -nc --arg name "$name" --argjson status "$status" --slurpfile body "$body" \
      '{name:$name,status:$status,body:$body[0]}'
  done
done

expected_count=$((${#profiles[@]} * 2))
actual_count=$(jq -s 'length' "$fixture_log")
[[ $actual_count == "$expected_count" ]] || {
  echo "Expected $expected_count GitLab API calls, observed $actual_count." >&2
  cat "$fixture_log" >&2
  exit 1
}
jq -se --argjson profiles "$(printf '%s\n' "${profiles[@]}" | jq -R . | jq -s .)" \
  'all(.[]; .method == "GET" and .private_token_present == true) and
    (map(.path) | sort) == ($profiles | map("/"+.+"/api/v4/user") | map([.,.]) | add | sort)' \
  "$fixture_log" >/dev/null || {
    echo 'GitLab requests did not match the expected profile-prefixed GETs and private-token.' >&2
    cat "$fixture_log" >&2
    exit 1
  }
stop_processes
trap - EXIT
printf 'PASS: %s original GitLab status recordings (six loopback profiles × personal/group token modes), outbound GET path and synthetic private-token verified. %s\n' \
  "$expected_count" "$recording"
