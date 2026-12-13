#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
root="$HOME/.local/lib/scarlett-native"
unit_dir="$HOME/.config/systemd/user"
native_env="$HOME/.config/scarlett/native.env"
units=(scarlett-native.service scarlett-native-velvet-feeder.service scarlett-native-velvet-merge.service)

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

mkdir -p "$unit_dir"
backup=$(mktemp -d "$root/.activate.XXXXXXXX")
changed=()
restore() {
  for path in "${changed[@]}"; do
    if [[ -e "$backup/${path##*/}" || -L "$backup/${path##*/}" ]]; then
      mv -Tf -- "$backup/${path##*/}" "$path"
    else
      rm -f -- "$path"
    fi
  done
  rm -rf -- "$backup"
}
trap restore EXIT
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
trap - EXIT
rm -rf -- "$backup"
printf 'Activated %s. Service state is unchanged. Run systemctl --user daemon-reload before restarting services.\n' "$release"
