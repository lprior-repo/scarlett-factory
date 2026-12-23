#!/usr/bin/env bash
# Builds the server and web UI into a release under ~/.local/lib/scarlett-native
# and switches the `current` link to it. Never starts or restarts the service.
set -euo pipefail

unit=scarlett-native.service
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
root=$HOME/.local/lib/scarlett-native
units=$HOME/.config/systemd/user
native_env=$HOME/.config/scarlett/native.env

fail() { printf 'install-service: %s\n' "$1" >&2; exit 1; }
usage() { echo 'Usage: install-service.sh [--stage | --activate RELEASE | --rollback]' >&2; exit 2; }

# Prints the real path of a release directly under the install root.
resolve() {
  local path
  path=$(realpath -e -- "$1" 2>/dev/null) || return 1
  [[ -d $path && ${path%/*} == "$root" && ${path##*/} =~ ^release\.[A-Za-z0-9]{8}$ ]] || return 1
  printf '%s\n' "$path"
}

# Replaces a link in one step so a reader never finds it missing.
link() {
  local next
  next=$(mktemp -u -- "${2%/*}/.link.XXXXXXXX") || return 1
  ln -s -- "$1" "$next" || return 1
  mv -fT -- "$next" "$2" || { rm -f -- "$next"; return 1; }
}

stage() {
  local binary
  cd -- "$repo"
  staging=$(mktemp -d -- "$root/release.XXXXXXXX")
  trap 'rm -rf -- "$staging"' EXIT
  binary=$(cargo build --release --locked -p scarlett-server --bin dev \
    --message-format=json-render-diagnostics | jq -r 'select(.executable != null) | .executable')
  [[ -x $binary ]] || fail 'cargo did not report the built server'
  install -m 755 -- "$binary" "$staging/scarlett-native"
  cargo run --quiet --release --locked --manifest-path verification/legacy-rust/factory-ops-cli/Cargo.toml \
    --bin build-web -- --repo-root "$repo" "$staging/ui" >&2
  install -D -m 644 -- "deploy/systemd/$unit" "$staging/systemd/$unit"
  trap - EXIT
  release=$staging
  echo "Staged release $release"
}

activate() {
  local old='' previous=''
  [[ -f $release/scarlett-native && ! -L $release/scarlett-native && -x $release/scarlett-native ]] ||
    fail 'release has no server executable'
  [[ -s $release/ui/index.html ]] || fail 'release has no web UI'
  [[ -s $release/systemd/$unit ]] || fail "release has no $unit"
  if [[ -e $root/current || -L $root/current ]]; then
    old=$(resolve "$root/current") || fail 'invalid current release'
  fi
  if [[ -e $root/previous || -L $root/previous ]]; then
    previous=$(resolve "$root/previous") || fail 'invalid previous release'
  fi
  mkdir -p -- "$units"
  link "$root/current/systemd/$unit" "$units/$unit" || fail "could not link $unit"
  if [[ -n $old && $old != "$release" ]]; then
    link "$old" "$root/previous" || fail 'could not record the previous release'
  fi
  if ! link "$release" "$root/current"; then
    [[ -z $previous ]] || link "$previous" "$root/previous"
    fail 'could not switch the current release'
  fi
  echo "Activated $release. The service was not restarted."
  echo "To run it: systemctl --user daemon-reload && systemctl --user restart $unit"
}

action=${1-install}
case $action in
  install) (( $# == 0 )) || usage ;;
  --stage | --rollback) (( $# == 1 )) || usage ;;
  --activate) (( $# == 2 )) || usage ;;
  *) usage ;;
esac

[[ $action == --stage || -f $native_env ]] ||
  fail "create $native_env from $repo/deploy/native.env.example and set a dedicated database and encryption key"

mkdir -p -- "$root"
root=$(cd -- "$root" && pwd -P)
release=''
case $action in
  install | --stage) stage ;;
  --activate) release=$(resolve "$2") || fail 'invalid release path' ;;
esac
[[ $action != --stage ]] || exit 0

exec 9<"$root"
flock 9
if [[ $action == --rollback ]]; then
  [[ -L $root/current && -L $root/previous ]] || fail 'no previous release to restore'
  release=$(resolve "$root/previous") || fail 'invalid previous release'
fi
activate
