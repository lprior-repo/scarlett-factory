#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} != --inner ]]; then
  APP=$(realpath -e -- "${1:-/tmp/scarlett-rust-anything.DigTexDv}")
  PROBE=$(realpath -e -- "${2:-${CARGO_TARGET_DIR:-$HOME/.cache/scarlett-workspace-fs-native.1796513940-target}/debug/dev}")
  for tool in bwrap initdb pg_ctl createdb curl jq npm node; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  trap 'rm -rf "$LAB"' EXIT
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" \
    --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv LAB "$LAB" --setenv ROOT "$ROOT" --setenv PROBE "$PROBE" \
    /bin/bash "$ROOT/run-factory-workspace-fs-http-oracle.sh" --inner
  exit $?
fi
APP=${APP:?}
LAB=${LAB:?}
PROBE=${PROBE:?}
mkdir -p "$LAB/home/work/.artifacts/nested" "$LAB/home/cold" "$LAB/home/denied" "$LAB/pgsock"
chmod 000 "$LAB/home/denied"
printf 'rendered note\n' >"$LAB/home/work/.artifacts/nested/note.txt"
touch -d '@1700000000' "$LAB/home/work/.artifacts/nested" "$LAB/home/work/.artifacts/nested/note.txt"
mkdir -p "$LAB/outside"
printf 'secret\n' >"$LAB/outside/secret.txt"
ln -s "$LAB/outside" "$LAB/home/escape"
ln -s "$LAB/outside" "$LAB/home/work/.artifacts/escape"
export HOME="$LAB/home" TZ=UTC

cleanup() {
  [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
  [[ ! -d "$LAB/home/denied" ]] || chmod 700 "$LAB/home/denied"
  pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
}
server=''
trap cleanup EXIT

pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}

inputs="$LAB/inputs.jsonl"
printf '%s\n' \
  '{"name":"list-root","method":"GET","path":"/web/fs/list"}' \
  '{"name":"fs-list-delete-method","method":"DELETE","path":"/web/fs/list"}' \
  '{"name":"codebase-head-method","method":"HEAD","path":"/web/codebase/resolve?path=work"}' \
  '{"name":"workspace-file-post-method","method":"POST","path":"/web/workspace/file?workspacePath=work&path=x","headers":{"Content-Type":"application/json"}}' \
  '{"name":"codebase-put-method","method":"PUT","path":"/web/codebase/resolve?path=work"}' \
  '{"name":"fs-list-foreign-origin","method":"GET","path":"/web/fs/list","headers":{"Origin":"https://untrusted.invalid"}}' \
  '{"name":"fs-list-foreign-host","method":"GET","path":"/web/fs/list","headers":{"Host":"example.invalid"}}' \
  '{"name":"list-outside-clamps","method":"GET","path":"/web/fs/list?path=%2Fetc"}' \
  '{"name":"list-symlink-escape-clamps","method":"GET","path":"/web/fs/list?path=escape"}' \
  '{"name":"list-nul-clamps","method":"GET","path":"/web/fs/list?path=bad%00path"}' \
  '{"name":"fs-list-permission-denied","method":"GET","path":"/web/fs/list?path=denied"}' \
  '{"name":"artifacts-empty","method":"GET","path":"/web/artifacts/list?path=cold"}' \
  '{"name":"artifacts-not-directory","method":"GET","path":"/web/artifacts/list?path=work%2F.artifacts%2Fnested%2Fnote.txt"}' \
  '{"name":"artifacts-missing","method":"GET","path":"/web/artifacts/list"}' \
  '{"name":"rendered-list","method":"GET","path":"/web/workspace/rendered/list?workspacePath=work&root=.artifacts"}' \
  '{"name":"rendered-traversal","method":"GET","path":"/web/workspace/rendered/list?workspacePath=work&root=..%2Foutside"}' \
  '{"name":"rendered-empty","method":"GET","path":"/web/workspace/rendered/list?workspacePath=cold&root=.artifacts"}' \
  '{"name":"workspace-file","method":"GET","path":"/web/workspace/file?workspacePath=work&path=.artifacts%2Fnested%2Fnote.txt"}' \
  '{"name":"workspace-file-backslash-traversal","method":"GET","path":"/web/workspace/file?workspacePath=work&path=.artifacts%5C..%5C..%5Coutside%5Csecret.txt"}' \
  '{"name":"workspace-file-traversal","method":"GET","path":"/web/workspace/file?workspacePath=work&path=.artifacts%2F..%2F..%2Foutside%2Fsecret.txt"}' \
  '{"name":"workspace-file-absolute","method":"GET","path":"/web/workspace/file?workspacePath=work&path=%2Fetc%2Fpasswd"}' \
  '{"name":"workspace-file-nul","method":"GET","path":"/web/workspace/file?workspacePath=work&path=.artifacts%2Fnested%2Fbad%00path"}' \
  '{"name":"workspace-file-symlink-escape","method":"GET","path":"/web/workspace/file?workspacePath=work&path=.artifacts%2Fescape%2Fsecret.txt"}' \
  '{"name":"codebase","method":"GET","path":"/web/codebase/resolve?path=work"}' \
  '{"name":"codebase-absolute-escape","method":"GET","path":"/web/codebase/resolve?path=%2Fetc%2Fpasswd"}' \
  '{"name":"codebase-encoded-traversal","method":"GET","path":"/web/codebase/resolve?path=%2e%2e%2Foutside"}' \
  '{"name":"workspace-changes-unavailable","method":"GET","path":"/web/workspace/changes?workspacePath=work"}' \
  '{"name":"workspace-patches-unavailable-default-scope","method":"GET","path":"/web/workspace/changes/patches?workspacePath=work"}' \
  '{"name":"workspace-patches-invalid-scope","method":"GET","path":"/web/workspace/changes/patches?workspacePath=work&scope=invalid"}' \
  '{"name":"workspace-tree-unavailable","method":"GET","path":"/web/workspace/tree?workspacePath=work"}' \
  '{"name":"workspace-files-unavailable","method":"GET","path":"/web/workspace/files?workspacePath=work"}' \
  >"$inputs"

start_app() {
  local mode=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
  if [[ $mode == original ]]; then
    env -i PATH="$PATH" HOME="$HOME" TZ=UTC PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=workspace-fs-local-only PORT=4127 HOST=127.0.0.1 \
      setsid env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
  else
    setsid env -i PATH=/nonexistent HOME="$HOME" TZ=UTC \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes PORT=4127 \
      "$PROBE" >"$log" 2>&1 &
  fi
  server=$!
  while (( SECONDS < deadline )); do
    if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
    kill -0 "$server" || { cat "$log" >&2; return 1; }
    sleep .2
  done
  cat "$log" >&2
  return 1
}

replay() {
  local stage=$1 line name method path status header
  while IFS= read -r line; do
    name=$(jq -r '.name' <<<"$line")
    method=$(jq -r '.method' <<<"$line")
    path=$(jq -r '.path' <<<"$line")
    : >"$LAB/body"
    local -a args=(-sS --max-time 10 -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
    if [[ $method == HEAD ]]; then args+=(--head); else args+=(-X "$method"); fi
    while IFS= read -r -d '' header; do args+=(-H "$header"); done < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
    status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
    # With --head curl writes the header block to -o; a HEAD response has no body.
    [[ $method != HEAD ]] || : >"$LAB/body"
    jq -nc --arg stage "$stage" --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
      {$stage,$name,$status,body:(if $body == "" then null else (try ($body|fromjson) catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key=="content-type" or .key=="vary" or (.key|startswith("access-control-"))))|from_entries)}'
  done <"$inputs"
}

for mode in original native; do
  start_app "$mode"
  replay "$mode" >"$LAB/$mode.jsonl"
  kill -TERM -- -"$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
  server=''
done
if ! diff -u <(jq -cS 'del(.stage)' "$LAB/original.jsonl") <(jq -cS 'del(.stage)' "$LAB/native.jsonl") >&2; then
  printf 'Native workspace filesystem routes diverged from the original\n' >&2
  exit 1
fi
cat "$LAB/original.jsonl"
if [[ ${1:-} == --inner ]]; then
  cleanup
fi
