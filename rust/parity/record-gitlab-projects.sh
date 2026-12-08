#!/usr/bin/env bash
# Record Scarlett's GitLab project-list behavior against synthetic loopback responses only.
set -euo pipefail

if (($# != 3)); then
  echo "usage: $0 ISOLATED_LAB RECORDER GITLAB_PROJECTS_FIXTURE" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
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
original_config="$lab/src/mastra/index.ts"
gitlab_api="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/api.js"
gitlab_integration="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/integration.js"
gitlab_routes="$lab/node_modules/@mastra/factory/dist/integrations/gitlab/routes.js"
[[ -f $original_config ]] || { echo "Missing original Scarlett config: $original_config" >&2; exit 2; }
# Keep the same source and credential guards as the status recorder: only the original
# Scarlett process, with its synthetic direct token, may speak to this loopback fixture.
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
[[ -f $gitlab_integration && -f $gitlab_routes ]] || {
  echo 'Missing pinned GitLab project-list integration or route source.' >&2; exit 2;
}
grep -Fq 'membership: "true"' "$gitlab_api" && grep -Fq 'per_page: 100' "$gitlab_api" || {
  echo 'Refusing: pinned GitLab project-list query contract changed.' >&2; exit 2;
}
grep -Fq 'if (projects.length < 100) break;' "$gitlab_integration" || {
  echo 'Refusing: pinned GitLab pagination contract changed.' >&2; exit 2;
}
grep -Fq 'registerApiRoute("/web/gitlab/projects"' "$gitlab_routes" || {
  echo 'Refusing: pinned GitLab projects route changed.' >&2; exit 2;
}
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2;
  }
done
for port in 4128 43935; do
  if ss -Hln "sport = :$port" | grep -q .; then
    echo "Refusing: TCP port $port is already occupied." >&2; exit 2
  fi
done
[[ -x $recorder && -x $fixture ]] || { echo 'Recorder and fixture must be executable.' >&2; exit 2; }

recording=$(mktemp -d "$lab/gitlab-projects-oracle.XXXXXX")
mkdir -p "$recording/home" "$recording/tmp"
token=synthetic-gitlab-token
clean=(env -i "PATH=$PATH" "HOME=$recording/home" "TMPDIR=$recording/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=gitlab-projects-private-oracle PORT=4128 HOST=127.0.0.1)
fixture_log="$recording/gitlab-projects-fixture.jsonl"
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
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43935/health >/dev/null 2>&1; then break; fi
  kill -0 "$fixture_pid" || { cat "$recording/fixture.stderr" >&2; exit 1; }
  sleep .1
done
curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:43935/health >/dev/null || {
  echo 'GitLab projects fixture did not become ready.' >&2; exit 1;
}

profiles=(empty paginated forbidden skip-409 detail-503 malformed-json malformed-shape)
for profile in "${profiles[@]}"; do
  name="gitlab-projects-$profile"
  base_url="http://127.0.0.1:43935/projects/$profile"
  input="$recording/$name-inputs.jsonl"
  jq -nc --arg name "$name" '{name:$name,method:"GET",path:"/web/gitlab/projects"}' >"$input"
  # This disposable wave intentionally has no legacy IDs: use an isolated, empty DB and
  # do not seed/migrate identity fixtures; the recorded response is the original route result.
  start_line=$(wc -l <"$fixture_log")
  mkdir -- "$recording/$name"
  "${clean[@]}" "GITLAB_ACCESS_TOKEN=$token" GITLAB_ACCESS_TOKEN_TYPE=personal "GITLAB_BASE_URL=$base_url" \
    "$recorder" app record "$recording/$name" --name "$name" --http --no-traps \
      --port 4128 --inputs "$input" --ready 'GET /health' --json \
      -- npm --prefix "$lab" run dev >"$recording/$name.record.json" || {
        cat "$recording/$name.record.json" >&2
        exit 1
      }
  jq -e '.cases == 1 and (.recorded | length == 1)' "$recording/$name.record.json" >/dev/null || {
    cat "$recording/$name.record.json" >&2
    echo "Recorder did not preserve the single original response for $name." >&2
    exit 1
  }
  # Rust Anything probes each recorded case twice. Assert all direct requests, page
  # sequence and synthetic credential presence; never rewrite the captured body.
  page_count=1
  [[ $profile == paginated ]] && page_count=2
  request_count=$((page_count * 2))
  if ! tail -n "+$((start_line + 1))" "$fixture_log" |
      jq -se --arg profile "$profile" --argjson pages "$page_count" --argjson count "$request_count" '
        def query($page):
          "/projects/" + $profile + "/api/v4/projects?membership=true&simple=true&with_issues_enabled=true&min_access_level=20&order_by=last_activity_at&sort=desc&page=" +
          ($page|tostring) + "&per_page=100";
        length == $count and all(.[]; .method == "GET" and .private_token_matches == true) and
        ([.[].path] == (if $pages == 1 then [query(1),query(1)] else [query(1),query(2),query(1),query(2)] end))
      ' >/dev/null; then
    echo "GitLab wire observations differed for $name." >&2
    exit 1
  fi
  dir=$(jq -er '.dir' "$recording/$name.record.json")
  status=$(awk '/^status = / {print $3}' "$dir/$name.toml")
  body="$dir/$name.body"
  case $profile in
    paginated)
      [[ $status == 200 ]]
      jq -e '(.projects | length == 101) and
        ([.projects[].projectId] == [range(1;102) | tostring])' "$body" >/dev/null
      ;;
    empty|skip-409)
      [[ $status == 200 ]]
      jq -e '.projects == []' "$body" >/dev/null
      ;;
    forbidden)
      [[ $status == 409 ]]
      jq -e '. == {"error":"gitlab_auth_failed","message":"forbidden"}' "$body" >/dev/null
      ;;
    detail-503|malformed-json|malformed-shape)
      [[ $status == 502 ]]
      jq -e '.error == "gitlab_fetch_failed" and (.message | type == "string")' "$body" >/dev/null
      ;;
  esac
  if grep -Fq -- "$token" "$body"; then
    echo "Synthetic credential leaked in $name." >&2
    exit 1
  fi
  printf 'Recorded %s status=%s outbound_requests=%s\n' "$name" "$status" "$request_count"
done

stop_processes
trap - EXIT
printf 'PASS: %s original GitLab projects recordings (loopback profiles including pagination/errors), outbound GET query/pages and synthetic private-token verified. %s\n' \
  "${#profiles[@]}" "$recording"
