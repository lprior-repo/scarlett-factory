#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
source "$repo_root/deploy/native-release-guard.sh"
scratch=$(mktemp -d "${TMPDIR:?}/scarlett-release-guard.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
mock_bin="$scratch/bin"
mkdir -p "$mock_bin"
export PATH="$mock_bin:$PATH"

fail() {
  printf 'native-release-guard test: %s\n' "$*" >&2
  exit 1
}

assert_eq() {
  [[ "$1" == "$2" ]] || fail "expected '$2', got '$1'"
}

write_manifest_for_token() {
  local binary="$1" directory="$2" capability="$3" digest signature
  digest=$(sha256sum -- "$binary")
  digest=${digest%% *}
  printf '%s\n' "$capability" > "$directory/release-capabilities"
  printf '%s\n' "$digest" > "$directory/release-binary.sha256"
  signature=$(printf '%s\n%s\n' "$capability" "$digest" | sha256sum)
  printf '%s\n' "${signature%% *}" > "$directory/release-manifest.sha256"
}

legacy_binary="$scratch/legacy-binary"
legacy_cwd="$scratch/legacy-cwd"
legacy_leak="$scratch/legacy-environment-leak"
cat > "$legacy_binary" <<EOF
#!/usr/bin/env bash
pwd > "$legacy_cwd"
if [[ -n \${DATABASE_URL-} || -n \${FACTORY_CREDENTIAL_ENCRYPTION_KEY-} ]]; then touch "$legacy_leak"; fi
exit 1
EOF
chmod +x "$legacy_binary"
if DATABASE_URL='postgres://secret' FACTORY_CREDENTIAL_ENCRYPTION_KEY='secret' \
  native_release_capability "$legacy_binary" >/dev/null; then
  fail "legacy binary unexpectedly reported a capability"
fi
[[ ! -e "$legacy_leak" ]] || fail "legacy capability probe inherited credentials"
probe_cwd=$(<"$legacy_cwd")
[[ "$probe_cwd" == "$TMPDIR"/scarlett-capability.* ]] \
  || fail "legacy capability probe did not use isolated cwd"
[[ ! -e "$probe_cwd" ]] || fail "legacy capability probe left its isolated cwd behind"

cat > "$mock_bin/systemctl" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
while [[ ${1-} == --user ]]; do shift; done
command=${1-}
shift || true
case "$command" in
  is-enabled)
    unit=$1
    if [[ -e "$MOCK_STATE/masked/$unit" ]]; then printf 'masked-runtime\n'; exit 1; fi
    printf 'static\n'
    ;;
  is-active)
    unit=$1
    if [[ -e "$MOCK_STATE/active/$unit" ]]; then printf 'active\n'; else printf 'inactive\n'; exit 3; fi
    ;;
  mask)
    [[ ${FAIL_MASK-0} != 1 ]] || exit 1
    while [[ ${1-} == --runtime || ${1-} == -- ]]; do shift; done
    for unit in "$@"; do touch "$MOCK_STATE/masked/$unit"; done
    printf 'mask\n' >> "$MOCK_LOG"
    ;;
  unmask)
    while [[ ${1-} == --runtime || ${1-} == -- ]]; do shift; done
    for unit in "$@"; do rm -f "$MOCK_STATE/masked/$unit"; done
    printf 'unmask\n' >> "$MOCK_LOG"
    if [[ ${BLOCK_UNMASK-0} == 1 ]]; then
      touch "$MOCK_STATE/unmask-entered"
      while [[ ! -e "$MOCK_STATE/allow-unmask" ]]; do sleep 0.02; done
    fi
    ;;
  stop)
    [[ ${FAIL_STOP-0} != 1 ]] || exit 1
    for unit in "$@"; do rm -f "$MOCK_STATE/active/$unit"; done
    printf 'stop\n' >> "$MOCK_LOG"
    if [[ ${BLOCK_STOP-0} == 1 ]]; then
      touch "$MOCK_STATE/stop-entered"
      while [[ ! -e "$MOCK_STATE/allow-stop" ]]; do sleep 0.02; done
    fi
    ;;
  start)
    for unit in "$@"; do
      if [[ -e "$MOCK_STATE/masked/$unit" ]]; then
        printf 'blocked-start\n' >> "$MOCK_LOG"
        exit 1
      fi
      if [[ ${FAIL_START_ONCE-} == "$unit" && ! -e "$MOCK_STATE/start-failed" ]]; then
        touch "$MOCK_STATE/start-failed"
        exit 1
      fi
      touch "$MOCK_STATE/active/$unit"
    done
    printf 'start\n' >> "$MOCK_LOG"
    ;;
  daemon-reload)
    printf 'reload\n' >> "$MOCK_LOG"
    ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$mock_bin/systemctl"
cat > "$mock_bin/systemd-run" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
environment_file=""
working_directory=""
dotenv=""
arguments=()
printf '%s\n' "$@" >> "$MOCK_ARGS"
for argument in "$@"; do
  case "$argument" in
    --property=EnvironmentFile=*) environment_file=${argument#*EnvironmentFile=} ;;
    --property=WorkingDirectory=*) working_directory=${argument#*WorkingDirectory=} ;;
    --property=Environment=*) dotenv=${argument#*Environment=} ;;
    --user|--quiet|--wait|--pipe|--collect|--property=Type=exec) ;;
    *) arguments+=("$argument") ;;
  esac
done
[[ -f "$environment_file" && -d "$working_directory" && "$dotenv" == MASTRA_SKIP_DOTENV=true ]] || exit 9
[[ ${#arguments[@]} == 2 && ${arguments[1]} == --rollback-preflight ]] || exit 10
printf 'preflight-envfile=%s cwd=%s\n' "$environment_file" "$working_directory" >> "$MOCK_LOG"
"${arguments[0]}" "${arguments[1]}"
EOF
chmod +x "$mock_bin/systemd-run"
cat > "$mock_bin/dx" <<'EOF'
#!/usr/bin/env bash
touch "$DX_MARKER"
exit 127
EOF
chmod +x "$mock_bin/dx"
cat > "$mock_bin/install" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
destination=${@: -1}
if [[ -n ${MUTATE_SOURCE-} && "$destination" == */bin/dev ]]; then
  sed -i 's/gitlab_authoring_retry_sidecar=1/gitlab_authoring_retry_sidecar=0/' "$MUTATE_SOURCE"
fi
exec /usr/bin/install "$@"
EOF
chmod +x "$mock_bin/install"
DX_MARKER="$scratch/dx-called"
export DX_MARKER

make_binary() {
  local path="$1" capability="$2"
  cat > "$path" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
RELEASE_CAPABILITY='@@CAPABILITY@@'
case ${1-} in
  --release-capabilities) printf '%s\n' "$RELEASE_CAPABILITY" ;;
  --rollback-preflight)
    systemctl --user start scarlett-native.service >/dev/null 2>&1 || true
    code=${PREFLIGHT_CODE:-0}
    if [[ "$code" != 0 ]]; then printf '%s\n' 'database_url=do-not-log' >&2; fi
    exit "$code"
    ;;
  --build-mode) printf 'scarlett-build-mode:native-only\n' ;;
  *) exit 2 ;;
esac
EOF
sed -i "s/@@CAPABILITY@@/$capability/" "$path"
  chmod +x "$path"
  native_write_release_manifest "$path" "${path%/*}"
"$path" --release-capabilities >/dev/null
}

setup_installer_case() {
  local name="$1"
  TEST_HOME="$scratch/$name"
  export HOME="$TEST_HOME"
  ROOT="$HOME/.local/lib/scarlett-native"
  export ROOT
  MOCK_STATE="$scratch/state-$name"
  MOCK_LOG="$scratch/log-$name"
  MOCK_ARGS="$scratch/args-$name"
  export MOCK_STATE MOCK_LOG MOCK_ARGS
  mkdir -p "$ROOT/release.aaaaaaaa/systemd" "$ROOT/release.bbbbbbbb/systemd" \
    "$ROOT/release.aaaaaaaa/ui" "$ROOT/release.bbbbbbbb/ui" \
    "$MOCK_STATE/active" "$MOCK_STATE/masked" "$HOME/.config/scarlett"
  printf '%s\n' 'DATABASE_URL=postgres://do-not-log' \
    'FACTORY_CREDENTIAL_ENCRYPTION_KEY=secret-do-not-log' > "$HOME/.config/scarlett/native.env"
  for release in "$ROOT/release.aaaaaaaa" "$ROOT/release.bbbbbbbb"; do
    printf '%s\n' '<html></html>' > "$release/ui/index.html"
    for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do
      printf '%s\n' '[Unit]' > "$release/systemd/$unit"
    done
  done
  make_binary "$ROOT/release.aaaaaaaa/scarlett-native" gitlab_authoring_retry_sidecar=0
  make_binary "$ROOT/release.bbbbbbbb/scarlett-native" gitlab_authoring_retry_sidecar=1
  for bin in scarlett-velvet-feeder scarlett-velvet-merge; do
    cp /bin/true "$ROOT/release.aaaaaaaa/$bin"
    cp /bin/true "$ROOT/release.bbbbbbbb/$bin"
  done
  ln -s releases-do-not-use "$ROOT/unrelated" 2>/dev/null || true
  ln -s "$ROOT/release.aaaaaaaa" "$ROOT/previous"
  ln -s "$ROOT/release.bbbbbbbb" "$ROOT/current"
  : > "$MOCK_LOG"
  unset FAIL_MASK FAIL_STOP FAIL_START_ONCE PREFLIGHT_CODE BLOCK_STOP BLOCK_UNMASK || true
}

unit_is_active() {
  [[ -e "$MOCK_STATE/active/$1" ]]
}

unit_is_masked() {
  [[ -e "$MOCK_STATE/masked/$1" ]]
}

assert_managed_state_restored() {
  local unit
  for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do
    unit_is_active "$unit" || fail "$unit was not restarted"
    unit_is_masked "$unit" && fail "$unit remained masked"
  done
  return 0
}

setup_installer_case success
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
if ! PREFLIGHT_CODE=0 deploy/install-native-user-service.sh --rollback >"$scratch/success-output" 2>&1; then
  cat "$scratch/success-output" >&2
  fail "successful downgrade failed"
fi
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.aaaaaaaa"
assert_managed_state_restored
if ! rg -q '^blocked-start$' "$MOCK_LOG"; then
  cat "$MOCK_LOG" >&2
  fail "preflight start race was not blocked"
fi
rg -q "preflight-envfile=$HOME/.config/scarlett/native.env" "$MOCK_LOG" \
  || fail "preflight did not receive the configured environment file"
if rg -q 'do-not-log|secret-do-not-log' "$MOCK_LOG"; then
  fail "preflight logged environment-file secrets"
fi
if rg -q 'do-not-log|secret-do-not-log' "$MOCK_ARGS"; then
  fail "preflight exposed environment-file secrets in argv"
fi
[[ $(rg -n '^mask$' "$MOCK_LOG" | head -1 | cut -d: -f1) -lt $(rg -n '^stop$' "$MOCK_LOG" | head -1 | cut -d: -f1) ]] || fail "units were not masked before stopping"

for code in 2 3; do
  setup_installer_case "preflight-$code"
  for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
  if PREFLIGHT_CODE="$code" deploy/install-native-user-service.sh --rollback >"$scratch/preflight-output" 2>&1; then
    fail "preflight code $code was accepted"
  fi
  if rg -q 'database_url=' "$scratch/preflight-output"; then
    fail "preflight leaked database output"
  fi
  assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
  assert_managed_state_restored
done

setup_installer_case mask-failure
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
FAIL_MASK=1 deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "mask failure was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do
  unit_is_active "$unit" || fail "$unit was stopped after mask failure"
done

setup_installer_case stop-failure
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
FAIL_STOP=1 deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "stop failure was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
assert_managed_state_restored

setup_installer_case signal-unmask
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
BLOCK_UNMASK=1 PREFLIGHT_CODE=0 deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 &
installer_pid=$!
for _ in {1..200}; do
  [[ -e "$MOCK_STATE/unmask-entered" ]] && break
  sleep 0.02
done
[[ -e "$MOCK_STATE/unmask-entered" ]] || fail "installer did not reach unmask"
kill -TERM "$installer_pid"
touch "$MOCK_STATE/allow-unmask"
wait "$installer_pid" 2>/dev/null && fail "unmask-interrupted installer reported success"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
assert_managed_state_restored

setup_installer_case unmanaged-process
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
bash -c 'cd -- "$1" && exec sleep 30' bash "$ROOT/release.bbbbbbbb" &
unmanaged_pid=$!
sleep 0.05
if PREFLIGHT_CODE=0 deploy/install-native-user-service.sh --rollback >/dev/null 2>&1; then
  kill "$unmanaged_pid" 2>/dev/null || true
  wait "$unmanaged_pid" 2>/dev/null || true
  fail "rollback ignored a lingering release-tree process"
fi
kill "$unmanaged_pid" 2>/dev/null || true
wait "$unmanaged_pid" 2>/dev/null || true
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
assert_managed_state_restored

setup_installer_case signal-cleanup
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
BLOCK_STOP=1 deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 &
installer_pid=$!
for _ in {1..100}; do
  [[ -e "$MOCK_STATE/stop-entered" ]] && break
  sleep 0.02
done
[[ -e "$MOCK_STATE/stop-entered" ]] || fail "installer did not reach quiesce"
kill -TERM "$installer_pid"
touch "$MOCK_STATE/allow-stop"
wait "$installer_pid" 2>/dev/null && fail "terminated installer reported success"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
assert_managed_state_restored

setup_installer_case start-failure
for unit in scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service; do touch "$MOCK_STATE/active/$unit"; done
FAIL_START_ONCE=scarlett-native-velvet-feeder.service deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "start failure was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
assert_managed_state_restored

setup_installer_case bad-manifest
printf '%s\n' gitlab_authoring_retry_sidecar=unsupported > "$ROOT/release.aaaaaaaa/release-capabilities"
deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "binary and manifest mismatch was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
[[ ! -s "$MOCK_LOG" ]] || fail "systemd was touched before manifest validation"

setup_installer_case stale-manifest
make_binary "$ROOT/release.aaaaaaaa/scarlett-native" gitlab_authoring_retry_sidecar=1
printf '%s\n' gitlab_authoring_retry_sidecar=0 > "$ROOT/release.aaaaaaaa/release-capabilities"
deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "stale unsupported manifest over a sidecar-capable binary was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
[[ ! -s "$MOCK_LOG" ]] || fail "systemd was touched before stale capability rejection"

setup_installer_case missing-capability-probe
cp "$legacy_binary" "$ROOT/release.aaaaaaaa/scarlett-native"
chmod +x "$ROOT/release.aaaaaaaa/scarlett-native"
write_manifest_for_token "$ROOT/release.aaaaaaaa/scarlett-native" "$ROOT/release.aaaaaaaa" gitlab_authoring_retry_sidecar=0
native_release_manifest "$ROOT/release.aaaaaaaa" >/dev/null \
  && fail "release with a missing capability probe was accepted"
deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "rollback to a release without an explicit capability probe was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
[[ ! -s "$MOCK_LOG" ]] || fail "systemd was touched before missing probe rejection"

setup_installer_case unknown-rollback
rm "$ROOT/release.aaaaaaaa/release-capabilities"
rm "$ROOT/release.bbbbbbbb/release-capabilities"
deploy/install-native-user-service.sh --rollback >/dev/null 2>&1 \
  && fail "rollback to an unclassified release was accepted"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.bbbbbbbb"
[[ ! -s "$MOCK_LOG" ]] || fail "systemd was touched for an unclassified release"

setup_installer_case legacy-forward
make_binary "$ROOT/release.aaaaaaaa/scarlett-native" gitlab_authoring_retry_sidecar=1
rm "$ROOT/release.bbbbbbbb/release-capabilities"
deploy/install-native-user-service.sh --activate "$ROOT/release.aaaaaaaa" >/dev/null 2>&1 \
  || fail "sidecar-capable forward activation from legacy release failed"
assert_eq "$(readlink "$ROOT/current")" "$ROOT/release.aaaaaaaa"

package_prefix="$scratch/package"
mkdir -p "$package_prefix/releases/20261214T120000Z-0123456789ab/bin" "$package_prefix/bin"
ln -s releases/20261214T120000Z-0123456789ab "$package_prefix/current"
make_binary "$package_prefix/current/bin/dev" gitlab_authoring_retry_sidecar=1
ln -s ../current/bin/dev "$package_prefix/bin/dev"
package_bin="$scratch/package-candidate"
make_binary "$package_bin" gitlab_authoring_retry_sidecar=0
scripts/package-native.sh --prefix "$package_prefix" --bin "$package_bin" >/dev/null 2>&1 \
  && fail "package-native accepted a sidecar downgrade"
assert_eq "$(readlink "$package_prefix/current")" releases/20261214T120000Z-0123456789ab
[[ ! -e "$DX_MARKER" ]] || fail "sidecar downgrade reached packaging"

package_prefix_upgrade="$scratch/package-upgrade"
mkdir -p "$package_prefix_upgrade/releases/20261214T120000Z-0123456789ab/bin" "$package_prefix_upgrade/bin"
ln -s releases/20261214T120000Z-0123456789ab "$package_prefix_upgrade/current"
cp /bin/true "$package_prefix_upgrade/current/bin/dev"
ln -s ../current/bin/dev "$package_prefix_upgrade/bin/dev"
make_binary "$package_bin" gitlab_authoring_retry_sidecar=1
if scripts/package-native.sh --prefix "$package_prefix_upgrade" --bin "$package_bin" >"$scratch/package-output" 2>&1; then
  fail "package build failure unexpectedly succeeded"
fi
if [[ ! -e "$DX_MARKER" ]]; then
  cat "$scratch/package-output" >&2
  fail "forward package upgrade was rejected before staging"
fi
assert_eq "$(readlink "$package_prefix_upgrade/current")" releases/20261214T120000Z-0123456789ab

package_prefix_race="$scratch/package-race"
mkdir -p "$package_prefix_race/releases/20261214T120000Z-0123456789ab/bin" "$package_prefix_race/bin"
ln -s releases/20261214T120000Z-0123456789ab "$package_prefix_race/current"
make_binary "$package_prefix_race/current/bin/dev" gitlab_authoring_retry_sidecar=1
ln -s ../current/bin/dev "$package_prefix_race/bin/dev"
make_binary "$package_bin" gitlab_authoring_retry_sidecar=1
MUTATE_SOURCE="$package_bin" scripts/package-native.sh --prefix "$package_prefix_race" --bin "$package_bin" >"$scratch/package-race-output" 2>&1 \
  && fail "package-native accepted a candidate that changed after policy check"
unset MUTATE_SOURCE
rg -q 'candidate capability changed' "$scratch/package-race-output" \
  || fail "package candidate race was not detected"
assert_eq "$(readlink "$package_prefix_race/current")" releases/20261214T120000Z-0123456789ab

package_prefix_stale="$scratch/package-stale"
mkdir -p "$package_prefix_stale/releases/20261214T120000Z-0123456789ab/bin" "$package_prefix_stale/bin"
ln -s releases/20261214T120000Z-0123456789ab "$package_prefix_stale/current"
make_binary "$package_prefix_stale/current/bin/dev" gitlab_authoring_retry_sidecar=0
write_manifest_for_token "$package_prefix_stale/current/bin/dev" "$package_prefix_stale/current" gitlab_authoring_retry_sidecar=1
ln -s ../current/bin/dev "$package_prefix_stale/bin/dev"
make_binary "$package_bin" gitlab_authoring_retry_sidecar=0
scripts/package-native.sh --prefix "$package_prefix_stale" --bin "$package_bin" >/dev/null 2>&1 \
  && fail "package downgrade accepted a current release whose probe conflicts with its manifest"
assert_eq "$(readlink "$package_prefix_stale/current")" releases/20261214T120000Z-0123456789ab

printf '%s\n' 'native release guard tests passed'
