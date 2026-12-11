#!/usr/bin/env bash
set -euo pipefail

app=$(realpath -e -- "${1:?usage: $0 SHIPPED_FACTORY_APP NATIVE_BINARY}")
binary=$(realpath -e -- "${2:?usage: $0 SHIPPED_FACTORY_APP NATIVE_BINARY}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
[[ -x $binary ]] || { printf 'Rust binary is not executable: %s\n' "$binary" >&2; exit 2; }
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/mastra"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
mkdir -p "$lab/tmp"
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$lab/tmp" --ro-bind / / --bind "$lab" "$lab" \
  --bind "$lab/mastra" "$app/.mastra" --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$app" \
  --setenv BINARY "$binary" --setenv LAB "$lab" --setenv ROOT "$root" \
  /bin/bash -euo pipefail -c '
    pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
    pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
    server=""
    cleanup() { [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true; pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
    trap cleanup EXIT
    start_app() {
      local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
      if [[ $kind == original ]]; then
        setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
          DATABASE_URL=postgres://factory@127.0.0.1:54339/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
          SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
          FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
          FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
      else
        setsid env -i PATH=/nonexistent HOME="$LAB/home" \
          DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
          SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
          FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
          "$BINARY" >"$log" 2>&1 &
      fi
      server=$!
      while (( SECONDS < deadline )); do
        curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
        kill -0 "$server" || { cat "$log" >&2; return 1; }
        sleep .2
      done
      cat "$log" >&2; return 1
    }
    stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=""; }
    replay() {
      while IFS= read -r line; do
        [[ -n $line ]] || continue
        name=$(jq -r .name <<<"$line"); method=$(jq -r .method <<<"$line"); path=$(jq -r .path <<<"$line")
        body=$(jq -r ".body // empty" <<<"$line")
        args=(-gsS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w "%{http_code}")
        while IFS= read -r -d "" header; do args+=(-H "$header"); done < <(jq -j "(.headers // {}) | to_entries[] | \"\(.key): \(.value)\\u0000\"" <<<"$line")
        if [[ -n $body ]]; then
          if [[ -z $(jq -r "(.headers // {}) | keys | map(ascii_downcase) | index(\"content-type\") // empty" <<<"$line") ]]; then
            args+=(-H "content-type: application/json")
          fi
          args+=(--data-binary "$body")
        fi
        status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
        jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" \
          "{name:\$name,status:\$status,body:(if \$body == \"\" then null else (try (\$body|fromjson|walk(if type == \"string\" then gsub(\"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\";\"<uuid>\") else . end)) catch \$body) end),headers:(\$headers|split(\"\\n\")|map(sub(\"\\r$\";\"\")|capture(\"^(?<key>[^:]+): *(?<value>.*)$\")|.key|=ascii_downcase|select(.key == \"content-type\" or .key == \"vary\" or (.key|startswith(\"access-control-\"))))|from_entries)}"
          "{name:\$name,status:\$status,body:(if \$body == \"\" then null else (\$body|try fromjson catch \$body) end),headers:(\$headers|split(\"\\n\")|map(sub(\"\\r$\";\"\")|capture(\"^(?<key>[^:]+): *(?<value>.*)$\")|.key|=ascii_downcase|select(.key == \"content-type\" or .key == \"vary\" or (.key|startswith(\"access-control-\"))))|from_entries)}"
      done < "$ROOT/factory-mastra-api-agent-controller-inputs.jsonl"
    }
    for kind in original native; do
      dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      createdb -h 127.0.0.1 -p 54339 -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      start_app "$kind"
      bash "$ROOT/sql/factory-controller-perm-view-glm-fixtures.sh" postgres://factory@127.0.0.1:54339/scarlett_rust_parity >/dev/null
      replay >"$LAB/$kind.jsonl"
      if [[ $kind == native ]]; then
        for pair in \
          "resource-session-threads-after-set:resource-session-threads-after-refused" \
          "resource-session-threads-after-source-set:resource-session-threads-after-source-refused" \
          "resource-session-threads-after-project-set:resource-session-threads-after-project-refused"
        do
          before_name=${pair%%:*}
          after_name=${pair#*:}
          before=$(jq -cS --arg name "$before_name" "select(.name == \$name) | .body" "$LAB/native.jsonl")
          after=$(jq -cS --arg name "$after_name" "select(.name == \$name) | .body" "$LAB/native.jsonl")
          [[ $before == "$after" ]] || {
            printf "Resource refusal changed the live thread listing for %s.\n" "$after_name" >&2
            exit 1
          }
        done
      fi
      stop_app
    done
    diff -u <(jq -cS "if (.body | type) == \"object\" and (.body.threads | type) == \"array\" then .body.threads |= map(del(.updatedAt)) else . end" "$LAB/original.jsonl") <(jq -cS "if (.body | type) == \"object\" and (.body.threads | type) == \"array\" then .body.threads |= map(del(.updatedAt)) else . end" "$LAB/native.jsonl")
    printf "Matched %s AgentController discovery HTTP cases against the shipped original.\n" "$(jq -s length "$LAB/original.jsonl")"
  ' bash
