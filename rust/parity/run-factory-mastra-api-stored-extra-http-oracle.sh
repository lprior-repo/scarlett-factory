#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        SKILLS_BASE_DIR="$LAB/skills" \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        SKILLS_BASE_DIR="$LAB/skills" "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Factory server was not ready (%s)\n' "$kind" >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  state_dump() {
    psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtq -v ON_ERROR_STOP=1 <<'SQL'
SELECT jsonb_build_object(
  'mcpClients', COALESCE((SELECT jsonb_agg((to_jsonb(c)-'activeVersionId'-'createdAt'-'updatedAt'-'createdAtZ'-'updatedAtZ') || jsonb_build_object('activeVersionNumber',v."versionNumber") ORDER BY c.id) FROM mastra_mcp_clients c LEFT JOIN mastra_mcp_client_versions v ON v.id=c."activeVersionId"),'[]'::jsonb),
  'mcpVersions', COALESCE((SELECT jsonb_agg(to_jsonb(v)-'id'-'createdAt'-'createdAtZ' ORDER BY v."mcpClientId",v."versionNumber") FROM mastra_mcp_client_versions v),'[]'::jsonb),
  'skills', COALESCE((SELECT jsonb_agg((to_jsonb(s)-'activeVersionId'-'createdAt'-'updatedAt'-'createdAtZ'-'updatedAtZ') || jsonb_build_object('activeVersionNumber',v."versionNumber") ORDER BY s.id) FROM mastra_skills s LEFT JOIN mastra_skill_versions v ON v.id=s."activeVersionId"),'[]'::jsonb),
  'skillVersions', COALESCE((SELECT jsonb_agg(to_jsonb(v)-'id'-'createdAt'-'createdAtZ' ORDER BY v."skillId",v."versionNumber") FROM mastra_skill_versions v),'[]'::jsonb),
  'workspaces', COALESCE((SELECT jsonb_agg((to_jsonb(w)-'activeVersionId'-'createdAt'-'updatedAt'-'createdAtZ'-'updatedAtZ') || jsonb_build_object('activeVersionNumber',v."versionNumber") ORDER BY w.id) FROM mastra_workspaces w LEFT JOIN mastra_workspace_versions v ON v.id=w."activeVersionId"),'[]'::jsonb),
  'workspaceVersions', COALESCE((SELECT jsonb_agg(to_jsonb(v)-'id'-'createdAt'-'createdAtZ' ORDER BY v."workspaceId",v."versionNumber") FROM mastra_workspace_versions v),'[]'::jsonb),
  'workflows', COALESCE((SELECT jsonb_agg(to_jsonb(w)-'createdAt'-'updatedAt'-'createdAtZ'-'updatedAtZ' ORDER BY w.id) FROM mastra_workflow_definitions w),'[]'::jsonb),
  'favorites', COALESCE((SELECT jsonb_agg(to_jsonb(f)-'createdAt' ORDER BY f."entityType",f."entityId",f."userId") FROM mastra_favorites f),'[]'::jsonb),
  'skillBlobs', COALESCE((SELECT jsonb_agg(to_jsonb(b)-'createdAt'-'createdAtZ' ORDER BY b.hash) FROM mastra_skill_blobs b),'[]'::jsonb)
)::text;
SQL
  }
  replay() {
    local input=${1:-$ROOT/factory-mastra-api-stored-extra-inputs.jsonl}
    : >"$LAB/mutations"
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      for marker in @mcp-v1 @mcp-v2 @mcp-latest; do
        if [[ $path == *"$marker"* ]]; then
          number=1
          [[ $marker != @mcp-v2 ]] || number=2
          [[ $marker != @mcp-latest ]] || number=$(psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtq -v ON_ERROR_STOP=1 -c 'SELECT MAX("versionNumber") FROM mastra_mcp_client_versions WHERE "mcpClientId"='"'oracle-mcp'" )
          version=$(psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtq -v ON_ERROR_STOP=1 -c 'SELECT id FROM mastra_mcp_client_versions WHERE "mcpClientId"='"'oracle-mcp'"' AND "versionNumber"='$number)
          path=${path//"$marker"/$version}
        fi
      done
      body=${body//@skill-path/$LAB/skills/oracle-skill}
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        def norm: walk(if type == "string" and test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";"i") then "<uuid>" elif type == "string" and test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T") then "<timestamp>" else . end);
        {name:$name,status:$status,body:(if $body == "" then null else (try ($body|fromjson|norm) catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|select(test("^[^:]+:"))|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
      if (( status < 400 )) && [[ $method == POST || $method == PATCH || $method == DELETE || $method == PUT ]]; then state_dump >>"$LAB/mutations"; fi
    done <"$input"
  }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    stop_app
    cp "$LAB/mutations" "$LAB/$kind.mutations"
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl") \
      || ! diff -u <(jq -cS . "$LAB/original.mutations") <(jq -cS . "$LAB/native.mutations"); then
    printf 'Native stored-extra HTTP/storage behavior diverged from shipped original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-stored-extra-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-stored-extra-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  mkdir -p "$LAB/skills/oracle-skill/references" "$LAB/skills/oracle-skill/scripts" "$LAB/skills/oracle-skill/assets"
  cat >"$LAB/skills/oracle-skill/SKILL.md" <<'SKILL'
---
name: Published Oracle Skill
description: Published from the local workspace
license: MIT
metadata: {"origin":"filesystem"}
---
Read the reference and execute the script.
SKILL
  printf 'Reference body.\n' >"$LAB/skills/oracle-skill/references/guide.md"
  printf '#!/bin/sh\nprintf ok\n' >"$LAB/skills/oracle-skill/scripts/run.sh"
  printf 'asset body\n' >"$LAB/skills/oracle-skill/assets/info.txt"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" \
    --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-mastra-api-stored-extra-http-oracle.sh" --inner
fi
