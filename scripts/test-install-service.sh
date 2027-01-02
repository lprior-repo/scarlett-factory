#!/usr/bin/env bash
set -Eeuo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
installer="$repo/scripts/install-service.sh"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/scarlett-install-service-test.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
home="$tmp/home"
mkdir -p -- "$home/.local/lib/scarlett-native" "$home/.config/scarlett" "$home/.config/systemd/user" "$tmp/backups"
printf 'DATABASE_URL=postgres://test\n' > "$home/.config/scarlett/native.env"

root="$home/.local/lib/scarlett-native"
make_release() {
  local name=$1
  mkdir -p -- "$root/$name/systemd"
  printf '#!/bin/sh\nexit 0\n' > "$root/$name/scarlett-native"
  chmod 0755 "$root/$name/scarlett-native"
  printf '#!/bin/sh\nexit 0\n' > "$root/$name/scarlett-safe-git"
  chmod 0755 "$root/$name/scarlett-safe-git"
  printf '[Service]\nExecStart=%s\n' "$root/$name/scarlett-native" > "$root/$name/systemd/scarlett-native.service"
  mkdir -p -- "$root/$name/ui"
  printf 'test\n' > "$root/$name/ui/index.html"
}

# Rollback must remain usable without a fresh backup because restore-native.sh
# restores the old database before this activation step.
make_release release.11111111
make_release release.22222222
ln -s release.22222222 "$root/current"
ln -s release.11111111 "$root/previous"
HOME="$home" BACKUP_DIR="$tmp/backups" bash "$installer" --rollback
[[ $(realpath "$root/current") == "$root/release.11111111" ]]
[[ $(realpath "$root/previous") == "$root/release.22222222" ]]
[[ $(readlink "$home/.config/systemd/user/scarlett-native.service") == "$root/current/systemd/scarlett-native.service" ]]

# Forward activation without a fresh backup is refused without changing current.
make_release release.33333333
if HOME="$home" BACKUP_DIR="$tmp/backups" bash "$installer" --activate "$root/release.33333333" >"$tmp/stdout" 2>"$tmp/stderr"; then
  echo 'expected forward activation to fail without a fresh backup' >&2
  exit 1
fi
[[ $(realpath "$root/current") == "$root/release.11111111" ]]
grep -q 'no database backup newer than' "$tmp/stderr"
leftover=$(find "$root" "$home/.config/systemd/user" -maxdepth 2 -type d -name '.link.*' -print -quit)
[[ -z "$leftover" ]] || {
  echo "link staging directory leaked: $leftover" >&2
  exit 1
}

echo 'install-service rollback and backup-gate checks passed'
