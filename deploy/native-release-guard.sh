native_release_capability() {
  local value parent scratch status
  parent=${TMPDIR:-$HOME/.cache/tmp}
  mkdir -p -- "$parent" || return 1
  scratch=$(mktemp -d "$parent/scarlett-capability.XXXXXXXX") || return 1
  if value=$(cd -- "$scratch" && timeout --kill-after=1s 5s env -i \
    PATH=/usr/bin:/bin MASTRA_SKIP_DOTENV=true "$1" --release-capabilities 2>/dev/null); then
    status=0
  else
    status=$?
  fi
  rm -rf -- "$scratch"
  [[ "$status" == 0 ]] || return 1
  [[ "$value" =~ ^gitlab_authoring_retry_sidecar=(0|1)$ ]] || return 1
  printf '%s\n' "$value"
}

native_write_release_manifest() {
  local binary="$1" directory="$2" capability digest record
  capability=$(native_release_capability "$binary") || return 1
  digest=$(sha256sum -- "$binary") || return 1
  digest=${digest%% *}
  [[ "$digest" =~ ^[0-9a-f]{64}$ ]] || return 1
  printf '%s\n' "$capability" > "$directory/release-capabilities" || return 1
  printf '%s\n' "$digest" > "$directory/release-binary.sha256" || return 1
  record=$(printf '%s\n%s\n' "$capability" "$digest" | sha256sum) || return 1
  record=${record%% *}
  [[ "$record" =~ ^[0-9a-f]{64}$ ]] || return 1
  printf '%s\n' "$record" > "$directory/release-manifest.sha256"
}

native_release_manifest() {
  local directory="$1"
  local manifest="$directory/release-capabilities"
  local checksum="$directory/release-binary.sha256"
  local signature="$directory/release-manifest.sha256"
  local binary="${2:-$directory/scarlett-native}"
  local value expected actual reported signed actual_signature
  [[ -f "$manifest" && ! -L "$manifest" && -f "$checksum" && ! -L "$checksum" \
    && -f "$signature" && ! -L "$signature" \
    && -f "$binary" && -x "$binary" ]] || return 1
  value=$(<"$manifest")
  [[ "$value" =~ ^gitlab_authoring_retry_sidecar=(0|1)$ ]] || return 1
  expected=$(<"$checksum")
  [[ "$expected" =~ ^[0-9a-f]{64}$ ]] || return 1
  actual=$(sha256sum -- "$binary") || return 1
  actual=${actual%% *}
  [[ "$actual" == "$expected" ]] || return 1
  signed=$(<"$signature")
  [[ "$signed" =~ ^[0-9a-f]{64}$ ]] || return 1
  actual_signature=$(printf '%s\n%s\n' "$value" "$expected" | sha256sum) || return 1
  actual_signature=${actual_signature%% *}
  [[ "$actual_signature" == "$signed" ]] || return 1
  reported=$(native_release_capability "$binary" 2>/dev/null || true)
  [[ "$reported" == "$value" ]] || return 1
  printf '%s\n' "$value"
}

native_release_preflight() {
  local binary="$1" environment_file="$2" working_directory="$3" status
  if timeout --kill-after=2s 20s systemd-run --user --quiet --wait --pipe --collect \
    --property=Type=exec \
    --property="EnvironmentFile=$environment_file" \
    --property="Environment=MASTRA_SKIP_DOTENV=true" \
    --property="WorkingDirectory=$working_directory" \
    "$binary" --rollback-preflight >/dev/null 2>&1; then
    return 0
  else
    status=$?
  fi
  case "$status" in
    2) printf '%s\n' 'release guard: rollback blocked by pending GitLab authoring work' >&2 ;;
    3) printf '%s\n' 'release guard: rollback preflight unavailable' >&2 ;;
    127) printf '%s\n' 'release guard: systemd preflight runner unavailable' >&2 ;;
    *) printf '%s\n' 'release guard: rollback preflight failed' >&2 ;;
  esac
  return 1
}

native_package_replacement_allowed() {
  case "$1:$2" in
    gitlab_authoring_retry_sidecar=1:*) return 0 ;;
    gitlab_authoring_retry_sidecar=0:gitlab_authoring_retry_sidecar=0) return 0 ;;
    *) return 1 ;;
  esac
}

native_processes_under() {
  local root="$1" proc executable directory
  for proc in /proc/[0-9]*; do
    [[ -d "$proc" ]] || continue
    executable=$(readlink -- "$proc/exe" 2>/dev/null) || executable=""
    directory=$(readlink -f -- "$proc/cwd" 2>/dev/null) || directory=""
    case "$executable" in
      "$root"/release.*|"$root"/release.*/*) return 0 ;;
    esac
    case "$directory" in
      "$root"/release.*|"$root"/release.*/*) return 0 ;;
    esac
  done
  return 1
}
