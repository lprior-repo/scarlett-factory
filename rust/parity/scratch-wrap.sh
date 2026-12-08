# Sourced by replay entrypoints as their first statement after `set`:
#   source "$(dirname -- "${BASH_SOURCE[0]}")/scratch-wrap.sh" "${BASH_SOURCE[0]}" "$@"
# Re-runs the entrypoint once under a managed scratch run root and returns in that child.
# The child sees SCARLETT_RUN_ROOT (scratch root, also TMPDIR) and SCARLETT_REPLAY_ARTIFACT_DIR.
#   - target-reaper-scratch installed: run under its lease; the launcher exports the TARGET_REAPER_* variables.
#   - launcher path exists but is not executable: fail closed.
#   - launcher absent: private per-run root under ~/.cache/tmp, removed on exit unless SCARLETT_REPLAY_KEEP_TMP=yes.

scratch_wrap() {
  local script launcher root rc=0
  script=$(realpath -e -- "$1") || exit 2
  shift
  # Sandboxed re-entry (`bwrap ... bash script --inner`) has a cleared environment and its scratch is already bound.
  if [[ ${1:-} == --inner ]]; then return 0; fi
  if [[ -n ${SCARLETT_SCRATCH_MANAGED:-} ]]; then
    export SCARLETT_RUN_ROOT=${TARGET_REAPER_RUN_ROOT:?managed scratch run lacks TARGET_REAPER_RUN_ROOT}
    export SCARLETT_REPLAY_ARTIFACT_DIR=${TARGET_REAPER_ARTIFACT_DIR:?managed scratch run lacks TARGET_REAPER_ARTIFACT_DIR}
    export TMPDIR=$SCARLETT_RUN_ROOT
    return 0
  fi
  launcher=${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}
  if [[ -e $launcher || -L $launcher ]]; then
    [[ -x $launcher ]] || { printf 'target-reaper scratch launcher is present but not executable: %s\n' "$launcher" >&2; exit 2; }
    exec "$launcher" run -- env SCARLETT_SCRATCH_MANAGED=1 bash "$script" "$@"
  fi
  local fallback_base=$HOME/.cache/tmp
  mkdir -p -- "$fallback_base"
  root=$(mktemp -d "$fallback_base/scarlett-scratch.XXXXXX")
  chmod 700 -- "$root"
  mkdir -- "$root/artifacts"
  trap 'if [[ ${SCARLETT_REPLAY_KEEP_TMP:-no} == yes ]]; then printf "Scratch retained: %s\n" "$root" >&2; else rm -rf -- "$root"; fi' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  env SCARLETT_SCRATCH_MANAGED=1 TARGET_REAPER_RUN_ROOT="$root" \
    TARGET_REAPER_ARTIFACT_DIR="$root/artifacts" TMPDIR="$root" bash "$script" "$@" || rc=$?
  exit "$rc"
}

scratch_wrap "$@"
