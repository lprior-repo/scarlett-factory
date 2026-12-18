#!/usr/bin/env bash
# Supply the Debian compiler path to child processes only. Scarlett still runs its own sandbox.
set -euo pipefail
if [[ "$(readlink /usr/bin/cc || true)" != /etc/alternatives/* ]]; then
  exec "$@"
fi
test -x /usr/bin/gcc
test -x /usr/bin/bwrap
root="$(mktemp -d "${TMPDIR:-$PWD}/scarlett-cc.XXXXXXXX")"
trap 'rm -f -- "$root/cc"; rmdir -- "$root"' EXIT
ln -s /usr/bin/gcc "$root/cc"
chmod 755 "$root"
bwrap --unshare-user --bind / / --dev /dev \
  --overlay-src /usr/bin --overlay-src "$root" --ro-overlay /usr/bin -- "$@"
