#!/usr/bin/env bash
# Builds the server and web UI into a release under ~/.local/lib/scarlett-native
# and switches the `current` link to it. Never starts or restarts a service.
set -euo pipefail

unit=scarlett-native.service
verifier_unit=scarlett-native-verifier.service
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
root=$HOME/.local/lib/scarlett-native
units=$HOME/.config/systemd/user
native_env=$HOME/.config/scarlett/native.env
keys=$HOME/.config/scarlett/verifier
state=$HOME/.local/state/scarlett

fail() { printf 'install-service: %s\n' "$1" >&2; exit 1; }
usage() { echo 'Usage: install-service.sh [--stage | --activate RELEASE | --rollback]' >&2; exit 2; }
present() { [[ -e $1 || -L $1 ]]; }

# Prints the real path of a release directly under the install root.
release_path() {
  local path
  path=$(realpath -e -- "$1" 2>/dev/null) || return 1
  [[ -d $path && ${path%/*} == "$root" && ${path##*/} =~ ^release\.[A-Za-z0-9]{8}$ ]] || return 1
  printf '%s\n' "$path"
}

# Replaces a link in one step so a reader never finds it missing.
link() {
  local staging next
  # Reserve a private same-filesystem directory before creating the symlink.
  # mktemp -u would leave a race where another user could claim the name.
  staging=$(mktemp -d -- "${2%/*}/.link.XXXXXXXX") || return 1
  next=$staging/link
  if ! ln -s -- "$1" "$next"; then
    rmdir -- "$staging"
    return 1
  fi
  if ! mv -fT -- "$next" "$2"; then
    rm -f -- "$next"
    rmdir -- "$staging"
    return 1
  fi
  rmdir -- "$staging"
}

stage() {
  local binary helper name
  cd -- "$repo"
  staging=$(mktemp -d -- "$root/release.XXXXXXXX")
  trap 'rm -rf -- "$staging"' EXIT
  # A busy host can otherwise hold the whole build to one or two jobs.
  export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-$(( ($(nproc) + 1) / 2 ))}
  binary=$(cargo build --release --locked -p scarlett-server --bin dev \
    --message-format=json-render-diagnostics | jq -r 'select(.executable != null) | .executable')
  [[ -x $binary ]] || fail 'cargo did not report the built server'
  install -m 755 -- "$binary" "$staging/scarlett-native"
  helper=$(cargo build --release --locked -p scarlett-runtime --bin scarlett-safe-git \
    --message-format=json-render-diagnostics | jq -r 'select(.executable != null) | .executable')
  [[ -x $helper ]] || fail 'cargo did not report the built safe-git helper'
  install -m 755 -- "$helper" "$staging/scarlett-safe-git"
  cargo run --quiet --release --locked --manifest-path tools/package/Cargo.toml \
    --bin build-web -- --repo-root "$repo" "$staging/ui" >&2
  for name in "$unit" "$verifier_unit"; do
    install -D -m 644 -- "deploy/systemd/$name" "$staging/systemd/$name"
  done
  trap - EXIT
  release=$staging
  echo "Staged release $release"
}

# Creates the directories the server and verifier share, and the verifier key
# pair once. Existing directories keep their mode, so a separate verifier
# account can be granted access. Never replaces or prints a key.
prepare_verifier() {
  local private=$keys/verifier.pk8 public=$keys/verifier.pub
  local verify=("$release/scarlett-native" verify)
  # Releases from before the single binary ship the verifier as its own program.
  [[ ! -x $release/scarlett-verify ]] || verify=("$release/scarlett-verify")
  (umask 077 && mkdir -p -- "$keys" "$state/artifacts" "$state"/verification/{requests,receipts,scratch}) ||
    fail 'could not create the verifier directories'
  chmod 700 -- "$keys"
  if ! present "$private"; then
    # Only the public key: another account holds the signing key.
    ! present "$public" || return 0
    env -i "${verify[@]}" keygen --private-key "$private" --public-key "$public" >/dev/null </dev/null ||
      fail 'could not create the verifier key pair'
    echo "Created the verifier key pair in $keys"
  fi
  present "$public" ||
    fail "$private exists without $public. Restore the public key, or move the private key away to generate a new pair."
  [[ -f $private && ! -L $private && $(stat -c %a -- "$private") =~ ^[0-7]?[4-7]00$ ]] ||
    fail "$private must be a regular file with mode 0600. If others could read it, move both key files away to generate a new pair."
}

activate() {
  local mode=$1 old='' previous='' services=$unit
  [[ -f $release/scarlett-native && ! -L $release/scarlett-native && -x $release/scarlett-native ]] ||
    fail 'release has no server executable'
  [[ -f $release/scarlett-safe-git && ! -L $release/scarlett-safe-git && -x $release/scarlett-safe-git ]] ||
    fail 'release has no safe-git helper executable'
  [[ -s $release/ui/index.html ]] || fail 'release has no web UI'
  [[ -s $release/systemd/$unit ]] || fail "release has no $unit"
  if present "$root/current"; then
    old=$(release_path "$root/current") || fail 'invalid current release'
    # An activated release's first start may upgrade the database schema, and
    # rollback does not undo that. Refuse to activate without a backup newer
    # than the release being replaced, unless this is the first activation.
    if [[ -n $old && $mode != --rollback ]]; then
      local newest_dump=''
      newest_dump=$(find "${BACKUP_DIR:-$HOME/scarlett-backups}" -maxdepth 1 \
        -name 'scarlett-*.dump' -newer "$old/scarlett-native" -print -quit 2>/dev/null || true)
      [[ -n $newest_dump ]] || fail "no database backup newer than $old in "\
        "${BACKUP_DIR:-$HOME/scarlett-backups}. Run scripts/backup-native.sh first, or set BACKUP_DIR."
    fi
  fi
  if present "$root/previous"; then
    previous=$(release_path "$root/previous") || fail 'invalid previous release'
  fi
  [[ ! -s $release/systemd/$verifier_unit ]] || prepare_verifier
  mkdir -p -- "$units"
  link "$root/current/systemd/$unit" "$units/$unit" || fail "could not link $unit"
  if [[ -n $old && $old != "$release" ]]; then
    link "$old" "$root/previous" || fail 'could not record the previous release'
  fi
  if ! link "$release" "$root/current"; then
    [[ -z $previous ]] || link "$previous" "$root/previous"
    fail 'could not switch the current release'
  fi
  if [[ -s $release/systemd/$verifier_unit ]]; then
    link "$root/current/systemd/$verifier_unit" "$units/$verifier_unit" ||
      fail "activated $release, but could not link $verifier_unit. Activate it again."
    services+=" $verifier_unit"
  else
    rm -f -- "$units/$verifier_unit"
  fi
  echo "Activated $release. No service was restarted."
  echo "To run it: systemctl --user daemon-reload && systemctl --user restart $services"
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
  --activate) release=$(release_path "$2") || fail 'invalid release path' ;;
esac
[[ $action != --stage ]] || exit 0

exec 9<"$root"
flock 9
if [[ $action == --rollback ]]; then
  [[ -L $root/current && -L $root/previous ]] || fail 'no previous release to restore'
  release=$(release_path "$root/previous") || fail 'invalid previous release'
fi
activate "$action"
