#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
root="$HOME/.local/lib/scarlett-native"
unit_dir="$HOME/.config/systemd/user"
native_env="$HOME/.config/scarlett/native.env"
units=(scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service)
source "$repo_root/deploy/native-release-guard.sh"

fail() {
  printf '%s\n' "$*" >&2
  exit 1
}

case "$#:${1-}" in
  0:|1:--stage|1:--rollback|2:--activate) ;;
  *) printf 'Usage: %s [--stage | --activate RELEASE | --rollback]\n' "${0##*/}" >&2; exit 2 ;;
esac
if [[ ${1-} != --stage && ! -f "$native_env" ]]; then
  fail "Create $native_env from $repo_root/deploy/native.env.example and set a dedicated database and encryption key."
fi
mkdir -p "$root"
root=$(realpath -e "$root")

resolve_release() {
  local path
  path=$(realpath -e -- "$1") || return 1
  [[ ${path%/*} == "$root" && ${path##*/} =~ ^release\.[[:alnum:]]{8}$ && -d "$path" ]] || return 1
  printf '%s\n' "$path"
}

stage() {
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo_root/rust/app/target}"
  if [[ "$CARGO_TARGET_DIR" != /* ]]; then CARGO_TARGET_DIR="$repo_root/$CARGO_TARGET_DIR"; fi
  cd "$repo_root"
  for crate in app velvet-feeder-rs velvet-merge-rs; do
    cargo build --locked --release --manifest-path "$repo_root/rust/$crate/Cargo.toml"
  done
  release=$(mktemp -d "$root/release.XXXXXXXX")
  trap 'rm -rf -- "$release"' EXIT
  scripts/build-web.sh "$release/ui"
  for bin in dev velvet-feeder velvet-merge; do
    install -m 0755 "$CARGO_TARGET_DIR/release/$bin" "$release/scarlett-${bin/dev/native}"
  done
  native_write_release_manifest "$release/scarlett-native" "$release" \
    || fail "Release does not report a recognized sidecar capability."
  mkdir "$release/systemd"
  for unit in "${units[@]}"; do
    install -m 0644 "deploy/systemd/$unit" "$release/systemd/$unit"
  done
  trap - EXIT
  printf 'Staged release %s\n' "$release"
}

if [[ $# == 0 || $1 == --stage ]]; then
  stage
  if [[ ${1-} == --stage ]]; then exit 0; fi
fi

exec 9<"$root"
flock -x 9
current="$root/current"
previous="$root/previous"
old=""
if [[ -L "$current" || -e "$current" ]]; then
  old=$(resolve_release "$current") || fail "Invalid current release"
fi
if [[ -e "$previous" || -L "$previous" ]]; then
  [[ -L "$previous" ]] && resolve_release "$previous" >/dev/null || fail "Invalid previous release"
fi
case ${1-} in
  --activate) release=$(resolve_release "$2") || fail "Invalid release path" ;;
  --rollback)
    [[ -n "$old" && -L "$previous" ]] || fail "No previous release to restore"
    release=$(resolve_release "$previous")
    ;;
esac

for bin in scarlett-native scarlett-velvet-feeder scarlett-velvet-merge; do
  [[ -f "$release/$bin" && -x "$release/$bin" && ! -L "$release/$bin" ]] || fail "Missing executable $bin"
done
[[ -s "$release/ui/index.html" ]] || fail "Missing release UI"
for unit in "${units[@]}"; do
  [[ -s "$release/systemd/$unit" && ! -L "$release/systemd/$unit" ]] || fail "Missing unit $unit"
done

release_capability=$(native_release_manifest "$release") \
  || fail "Release capability manifest is missing, invalid, or does not match its binary."
old_capability=""
if [[ -n "$old" ]]; then
  old_capability=$(native_release_manifest "$old" 2>/dev/null || true)
  old_capability=${old_capability:-unknown}
fi
active_units=()
masked=0
guarded=0
mask_attempted=0
backup=""
changed=()
restore_activation() {
  local rc=$?
  local restore_links=1
  if [[ "$rc" -ne 0 && ${#changed[@]} -gt 0 ]]; then
    if [[ "$guarded" == 1 && "$masked" == 0 ]]; then
      if systemctl --user mask --runtime -- "${units[@]}" >/dev/null 2>&1 \
        && systemctl --user stop "${units[@]}" >/dev/null 2>&1; then
        masked=1
      else
        restore_links=0
        printf '%s\n' 'release guard: could not quiesce selected services; leaving selected release in place' >&2
      fi
    fi
  fi
  if [[ "$rc" -ne 0 && "$restore_links" == 1 ]]; then
    for path in "${changed[@]}"; do
      if [[ -n "$backup" && ( -e "$backup/${path##*/}" || -L "$backup/${path##*/}" ) ]]; then
        mv -Tf -- "$backup/${path##*/}" "$path"
      else
        rm -f -- "$path"
      fi
    done
    systemctl --user daemon-reload >/dev/null 2>&1 || true
  fi
  if [[ "$guarded" == 1 && "$mask_attempted" == 1 ]]; then
    systemctl --user unmask --runtime -- "${units[@]}" >/dev/null 2>&1 || true
    systemctl --user daemon-reload >/dev/null 2>&1 || true
  fi
  if [[ "$rc" -ne 0 && "$restore_links" == 1 && ${#active_units[@]} -gt 0 ]]; then
    systemctl --user start "${active_units[@]}" >/dev/null 2>&1 || true
  fi
  [[ -z "$backup" ]] || rm -rf -- "$backup"
  return "$rc"
}
if [[ "$release_capability" == gitlab_authoring_retry_sidecar=0 \
    && "$old_capability" == unknown ]]; then
  fail "Current release capability is unknown; refusing a sidecar downgrade."
fi
if [[ "$old_capability" == gitlab_authoring_retry_sidecar=1 \
    && "$release_capability" == gitlab_authoring_retry_sidecar=0 ]]; then
  for unit in "${units[@]}"; do
    enabled=$(systemctl --user is-enabled "$unit" 2>/dev/null || true)
    case "$enabled" in
      enabled|enabled-runtime|linked|linked-runtime|alias|static|indirect|disabled|generated|transient) ;;
      masked|masked-runtime) fail "A Scarlett unit is already masked; refusing downgrade." ;;
      *) fail "Could not determine Scarlett unit enablement; refusing downgrade." ;;
    esac
    state=$(systemctl --user is-active "$unit" 2>/dev/null || true)
    case "$state" in
      active) active_units+=("$unit") ;;
      inactive|failed) ;;
      *) fail "Could not determine Scarlett service state; refusing downgrade." ;;
    esac
  done
  guarded=1
  trap restore_activation EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  mask_attempted=1
  systemctl --user mask --runtime -- "${units[@]}" >/dev/null \
    || fail "Could not block Scarlett service starts; refusing downgrade."
  masked=1
  systemctl --user stop "${units[@]}" >/dev/null \
    || fail "Could not stop Scarlett services; refusing downgrade."
  for unit in "${units[@]}"; do
    state=$(systemctl --user is-active "$unit" 2>/dev/null || true)
    [[ "$state" == inactive || "$state" == failed ]] \
      || fail "A Scarlett service remains active; refusing downgrade."
  done
  native_processes_under "$root" && fail "A Scarlett process remains outside the managed service set; refusing downgrade."
  native_release_preflight "$old/scarlett-native" "$native_env" "$old" \
    || fail "Current release is not safe to downgrade."
fi

mkdir -p "$unit_dir"
backup=$(mktemp -d "$root/.activate.XXXXXXXX")
trap restore_activation EXIT
link_release() {
  local target=$1 path=$2
  if [[ -L "$path" && $(readlink "$path") == "$target" ]]; then return; fi
  if [[ -L "$path" || -f "$path" ]]; then cp -a -- "$path" "$backup/"; fi
  ln -s -- "$target" "$backup/next"
  mv -Tf -- "$backup/next" "$path"
  changed+=("$path")
}
for unit in "${units[@]}"; do
  link_release "$current/systemd/$unit" "$unit_dir/$unit"
done
if [[ -n "$old" && $old != "$release" ]]; then link_release "$old" "$previous"; fi
link_release "$release" "$current"
if [[ "$masked" == 1 ]]; then
  systemctl --user daemon-reload >/dev/null \
    || fail "Could not reload the selected release units."
  masked=0
  systemctl --user unmask --runtime -- "${units[@]}" >/dev/null \
    || fail "Could not restore Scarlett service masks."
  if [[ ${#active_units[@]} -gt 0 ]]; then
    systemctl --user start "${active_units[@]}" \
      || fail "Selected release failed to start; restoring the previous release."
  fi
fi
trap - EXIT
trap - HUP INT TERM
rm -rf -- "$backup"
if [[ "$guarded" == 1 ]]; then
  printf 'Activated %s. Previously active services were restarted.\n' "$release"
else
  printf 'Activated %s. Service state is unchanged. Run systemctl --user daemon-reload before restarting services.\n' "$release"
fi
