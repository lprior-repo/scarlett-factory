#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:-} == serve ]]; then
  read -r REQUEST_METHOD target _
  export REQUEST_METHOD PATH_INFO="${target%%\?*}" QUERY_STRING=''
  [[ $target != *\?* ]] || QUERY_STRING=${target#*\?}
  case "$PATH_INFO" in
    /trusted-fixture.git/info/refs|/trusted-fixture.git/git-upload-pack|/trusted-fixture.git/git-receive-pack) ;;
    *) exit 2 ;;
  esac
  auth=
  while IFS= read -r header; do
    header=${header%$'\r'}
    [[ -n $header ]] || break
    case ${header,,} in
      content-type:*) export CONTENT_TYPE="${header#*: }" ;;
      content-length:*) export CONTENT_LENGTH="${header#*: }" ;;
      authorization:*) auth=${header#*: } ;;
    esac
  done
  if [[ $auth != "Basic $(printf 'x-access-token:fixture-only' | base64)" ]]; then
    printf 'HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n'
    exit
  fi
  printf '%s %s\n' "$REQUEST_METHOD" "$PATH_INFO" >>requests
  if [[ -e pause-ls-remote && $PATH_INFO == /trusted-fixture.git/info/refs ]]; then
    : >ls-remote-started
    for _ in {1..600}; do
      [[ -e release-ls-remote ]] && break
      sleep .1
    done
    [[ -e release-ls-remote ]] || {
      printf 'HTTP/1.1 504 Gateway Timeout\r\nConnection: close\r\n\r\n'
      exit
    }
  fi
  if [[ -e create-branch-on-receive-pack && $PATH_INFO == /trusted-fixture.git/info/refs && $QUERY_STRING == service=git-receive-pack ]]; then
    read -r branch revision <create-branch-on-receive-pack
    git -C trusted-fixture.git update-ref "refs/heads/$branch" "$revision" ""
    mv create-branch-on-receive-pack branch-race-created
  fi
  printf 'HTTP/1.1 200 OK\r\nConnection: close\r\n'
  export GIT_PROJECT_ROOT="$PWD" GIT_HTTP_EXPORT_ALL=1 REMOTE_USER=fixture
  exec git http-backend
fi

start_remote() {
  local scheme=http listener=TCP-LISTEN:0,bind=127.0.0.1,reuseaddr,fork
  cp "$repo/rust/parity/git-remote-lab.sh" "$lab/serve.sh"
  if [[ ${SCARLETT_REPLAY_GIT_TLS:-no} == yes ]]; then
    openssl req -x509 -newkey rsa:2048 -nodes -keyout "$lab/ca.key" -out "$lab/ca.crt" \
      -days 1 -subj '/CN=Scarlett replay CA' \
      -addext 'basicConstraints=critical,CA:TRUE' \
      -addext 'keyUsage=critical,keyCertSign,cRLSign' >/dev/null 2>&1
    openssl req -newkey rsa:2048 -nodes -keyout "$lab/server.key" -out "$lab/server.csr" \
      -subj '/CN=localhost' >/dev/null 2>&1
    printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n' >"$lab/server.ext"
    openssl x509 -req -in "$lab/server.csr" -CA "$lab/ca.crt" -CAkey "$lab/ca.key" \
      -CAcreateserial -out "$lab/server.crt" -days 1 -extfile "$lab/server.ext" >/dev/null 2>&1
    chmod 600 "$lab/ca.key" "$lab/server.key"
    scheme=https
    listener="OPENSSL-LISTEN:0,bind=127.0.0.1,reuseaddr,fork,cert=$lab/server.crt,key=$lab/server.key,verify=0"
  elif [[ ${SCARLETT_REPLAY_GIT_TLS:-no} != no ]]; then
    echo 'SCARLETT_REPLAY_GIT_TLS must be yes or no.' >&2
    return 2
  fi
  (cd "$lab" && exec env -i PATH=/usr/bin:/bin HOME="$lab/pghome" GIT_CONFIG_NOSYSTEM=1 \
    socat -d -d "$listener" 'EXEC:bash serve.sh serve') 2>"$lab/remote.log" &
  remote_pid=$!
  trap 'kill "$remote_pid" 2>/dev/null || true; wait "$remote_pid" 2>/dev/null || true; slice_lab_cleanup' EXIT
  for _ in {1..100}; do
    remote_port=$(sed -n 's/.*listening on .*127\.0\.0\.1:\([0-9]*\)$/\1/p' "$lab/remote.log" | head -1)
    [[ -z $remote_port ]] || break
    sleep .05
  done
  [[ -n $remote_port ]] || { cat "$lab/remote.log" >&2; return 1; }
  remote_url="$scheme://127.0.0.1:$remote_port/trusted-fixture.git"
  if [[ $scheme == https ]]; then
    local rc=0
    env -i PATH=/usr/bin:/bin curl -s --max-time 5 "$remote_url" >/dev/null || rc=$?
    [[ $rc == 60 ]] || { echo "Expected untrusted replay certificate, got curl status $rc" >&2; return 1; }
  fi
  branch=scarlett/verified
  file=approved-tool-fixture/src/lib.rs
  git -C "$lab/worktree" restore "$file"
  sed -i 's/2 + 2, 4/3 + 2, 5/' "$lab/worktree/$file"
  git -C "$lab/worktree" diff -U1 -- "$file" >"$lab/change.patch"
  git -C "$lab/worktree" add "$file"
  tree=$(git -C "$lab/worktree" write-tree)
  printf 'compile_error!("not the remote");\n' >"$lab/worktree/$file"
  patch_args=$(jq -cn --arg patch "$(cat "$lab/change.patch")" '{patch:$patch}')
  publish_args=$(jq -cn --arg tree "$tree" --arg branch "$branch" --arg url "$remote_url" \
    '{tree:$tree,branch:$branch,repository:$url,message:"Verify addition in fixture"}')
}

publish_fixtures() {
  model_call 1 factory_read_file "$(jq -cn --arg path "$file" '{path:$path}')"
  model_call 2 factory_apply_patch "$patch_args"
  if [[ $mode != --unverified-publish ]]; then
    model_call 3 run_cargo_test '{"package":"approved_tool_fixture"}'
  fi
  model_call 4 factory_publish "$publish_args"
  jq -c 'del(.matchContains)' "$original/x2_turn_final_text.jsonl" >"$fixtures/x5.jsonl"
}

model_call() {
  jq -c --arg id "fixture_$1" --arg name "$2" --argjson args "$3" \
    '.response.chunks[1].choices[0].delta.tool_calls[0] |=
      (.id=$id | .function={name:$name,arguments:($args|tojson)})' \
    "$original/x1_turn_tool_call.jsonl" >"$fixtures/x$1.jsonl"
}

verify_publish() {
  local mirror="$lab/trusted-fixture.git"
  if grep -qF -e fixture-only -e "$(printf 'x-access-token:fixture-only' | base64)" "$lab/events" "$lab/before.json"; then
    return 1
  fi
  [[ $(git -C "$mirror" rev-parse HEAD) == "$mirror_revision" ]]
  grep -qx 'POST /trusted-fixture.git/git-upload-pack' "$lab/requests"
  if [[ $mode == --deny-publish ]]; then
    [[ -z $(git -C "$mirror" for-each-ref "refs/heads/$branch") ]]
    [[ $(grep -c git-receive-pack "$lab/requests" || true) == 0 ]]
    return
  fi
  [[ $(git -C "$mirror" rev-parse "$branch^{tree}") == "$tree" ]]
  [[ $(git -C "$mirror" rev-parse "$branch^") == "$mirror_revision" ]]
  [[ $(grep -cx 'POST /trusted-fixture.git/git-receive-pack' "$lab/requests") == 1 ]]
  local commit
  commit=$(git -C "$mirror" rev-parse "$branch")
  grep -q "$commit" "$lab/before.json"
}
