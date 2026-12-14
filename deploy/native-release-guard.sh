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

native_release_manifest() {
  local manifest="$1/release-capabilities"
  local binary="$1/scarlett-native"
  local value
  [[ -f "$manifest" && ! -L "$manifest" && -f "$binary" && -x "$binary" ]] || return 1
  value=$(<"$manifest")
  [[ "$value" =~ ^gitlab_authoring_retry_sidecar=(0|1)$ ]] || return 1
  printf '%s\n' "$value"
}

native_release_preflight() {
  local status
  if "$1" --rollback-preflight >/dev/null 2>&1; then
    return 0
  else
    status=$?
  fi
  case "$status" in
    2) printf '%s\n' 'release guard: rollback blocked by pending GitLab authoring work' >&2 ;;
    3) printf '%s\n' 'release guard: rollback preflight unavailable' >&2 ;;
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
