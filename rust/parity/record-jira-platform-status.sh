#!/usr/bin/env bash
# Record Scarlett's Jira status behavior in Mastra Platform mode against synthetic loopback Connect responses only.
# Starts its own disposable PostgreSQL cluster; run it in a loopback-only network namespace (run-all-replays.sh or netns-run.sh).
set -euo pipefail

if (($# != 3)); then
  echo "usage: $0 ISOLATED_LAB RECORDER JIRA_PLATFORM_CONNECT_FIXTURE" >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    echo 'Refusing: recorder must run in a namespace with loopback as its only interface.' >&2
    exit 2
  fi
done </proc/net/dev
node_bin=/home/lewis/.local/share/mise/installs/node/20.20.2/bin
[[ -x $node_bin/node ]] || { echo "Missing pinned Node 20.20.2 at $node_bin." >&2; exit 2; }
PATH="$node_bin:$PATH"
[[ $(node --version) == v20.20.2 ]] || { echo 'Pinned Node 20.20.2 is not first on PATH.' >&2; exit 2; }
for tool in ss curl jq realpath npm; do
  command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
fixture=$(realpath -e -- "$3")
original_config="$lab/src/mastra/index.ts"
factory_js="$lab/node_modules/@mastra/factory/dist/factory.js"
connect_client="$lab/node_modules/@mastra/connect/dist/index.js"
[[ -f $original_config ]] || { echo "Missing original Scarlett config: $original_config" >&2; exit 2; }
# Scarlett signs requests from this loopback-only server in as its one local admin.
grep -Fq 'auth: new LocalFactoryAuth()' "$original_config" || {
  echo 'Refusing: original source no longer configures Scarlett LocalFactoryAuth.' >&2; exit 2;
}
grep -Fq 'process.env.MASTRA_PLATFORM_ACCESS_TOKEN?.trim()' "$factory_js" || {
  echo 'Refusing: original factory no longer detects MASTRA_PLATFORM_ACCESS_TOKEN.' >&2; exit 2;
}
grep -Fq 'process.env.MASTRA_PROJECT_ID?.trim()' "$factory_js" || {
  echo 'Refusing: original factory no longer reads MASTRA_PROJECT_ID.' >&2; exit 2;
}
grep -Fq 'process.env.MASTRA_INTEGRATIONS_API_URL?.trim()' "$connect_client" || {
  echo 'Refusing: pinned Connect client no longer reads MASTRA_INTEGRATIONS_API_URL.' >&2; exit 2;
}
grep -Fq 'authorization: `Bearer ${accessToken}`' "$connect_client" || {
  echo 'Refusing: pinned Connect client no longer sends the expected Bearer authorization.' >&2; exit 2;
}
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2;
  }
done
for port in 4208 44208; do
  if ss -Hln "sport = :$port" | grep -q .; then
    echo "Refusing: TCP port $port is already occupied." >&2; exit 2
  fi
done
[[ -x $recorder && -x $fixture ]] || { echo 'Recorder and fixture must be executable.' >&2; exit 2; }

script_dir=$(dirname -- "${BASH_SOURCE[0]}")
# shellcheck source=jira-platform-status-postgres.sh
source "$script_dir/jira-platform-status-postgres.sh"
fixture_pid=
stop_processes() {
  if [[ -n ${fixture_pid:-} ]]; then
    kill -TERM "$fixture_pid" 2>/dev/null || true
    wait "$fixture_pid" 2>/dev/null || true
    fixture_pid=
  fi
}
cleanup() {
  local status=$?
  stop_processes
  jira_status_pg_stop "$status"
}
trap cleanup EXIT
jira_status_pg_start

recording=$(mktemp -d "$lab/jira-platform-status-oracle.XXXXXX")
mkdir -p "$recording/tmp"
token=synthetic-platform-token
project_id=00000000-0000-4000-8000-0000000000aa
clean=(env -i "PATH=$PATH" "TMPDIR=$recording/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$JIRA_STATUS_DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=jira-platform-status-private-oracle PORT=4208 HOST=127.0.0.1)
fixture_log="$recording/jira-platform-connect-fixture.jsonl"
: >"$fixture_log"
env -i PATH="$PATH" HOME="$recording/home" "$fixture" "$fixture_log" >"$recording/fixture.stdout" 2>"$recording/fixture.stderr" &
fixture_pid=$!
for ((attempt = 0; attempt < 100; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:44208/health >/dev/null 2>&1; then break; fi
  kill -0 "$fixture_pid" || { cat "$recording/fixture.stderr" >&2; exit 1; }
  sleep .1
done
curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:44208/health >/dev/null || {
  echo 'Jira platform Connect fixture did not become ready.' >&2; exit 1;
}

# Each profile selects one project-connection response; each gets a fresh original because
# the Connect base URL and project id are read at startup.
profiles=(empty active mixed not-connected unauthorized upstream-failure malformed-json no-project-id)
for profile in "${profiles[@]}"; do
  name="jira-status-platform-$profile"
  fixture_profile=$profile
  project_env=("MASTRA_PROJECT_ID=$project_id")
  if [[ $profile == no-project-id ]]; then
    fixture_profile=active
    project_env=()
  fi
  base_url="http://127.0.0.1:44208/$fixture_profile"
  input="$recording/$name-inputs.jsonl"
  jq -nc --arg name "$name" '{name:$name,method:"GET",path:"/web/jira/status"}' >"$input"
  start_line=$(wc -l <"$fixture_log")
  mkdir -p -- "$recording/$name-home"; mkdir -- "$recording/$name"
  "${clean[@]}" "HOME=$recording/$name-home" "MASTRA_PLATFORM_ACCESS_TOKEN=$token" \
    "MASTRA_INTEGRATIONS_API_URL=$base_url" "${project_env[@]}" \
    "$recorder" app record "$recording/$name" --name "$name" --http --no-traps \
      --port 4208 --inputs "$input" --ready 'GET /health' --ready-timeout 240 --json \
      -- npm --prefix "$lab" run dev >"$recording/$name.record.json" || {
        cat "$recording/$name.record.json" >&2
        exit 1
      }
  jq -e '.cases == 1 and (.recorded | length == 1)' "$recording/$name.record.json" >/dev/null || {
    cat "$recording/$name.record.json" >&2
    echo "Recorder did not preserve the single original response for $name." >&2
    exit 1
  }
  # Every Connect call the original made must carry the synthetic bearer; no other calls are allowed.
  tail -n "+$((start_line + 1))" "$fixture_log" |
    jq -se --arg profile "$fixture_profile" \
      'length >= 1 and all(.[]; .profile == $profile and .bearer_present == true)' >/dev/null || {
      echo "Unexpected Connect wire observations for $name." >&2
      exit 1
    }
  dir=$(jq -er '.dir' "$recording/$name.record.json")
  body="$dir/$name.body"
  status=$(awk '/^status = / {print $3}' "$dir/$name.toml")
  if grep -Fq -- "$token" "$body"; then
    echo "Synthetic platform credential leaked in $name." >&2
    exit 1
  fi
  jq -nc --arg name "$name" --argjson status "$status" --slurpfile body "$body" \
    '{name:$name,status:$status,body:$body[0]}'
done

stop_processes
printf 'PASS: %s original Jira platform status recordings (Connect loopback fixture, Bearer verified). %s\n' \
  "${#profiles[@]}" "$recording"
