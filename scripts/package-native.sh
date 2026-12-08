#!/usr/bin/env bash
# Installs a built native `dev` binary and the pinned Factory SPA into a prefix:
#   <prefix>/bin/dev
#   <prefix>/share/scarlett/studio                 (Factory SPA, served when MASTRACODE_UI_DIST is unset)
#   <prefix>/share/scarlett/licenses/mastra-<v>/LICENSE.md
#
# Usage:
#   cargo build --offline --locked --release --features native-only --manifest-path rust/app/Cargo.toml
#   scripts/package-native.sh --prefix DIR --bin rust/app/target/release/dev
#
# The binary must be the `native-only` build: the default build spawns the Node comparison original.
# The SPA comes from scripts/build-studio-assets.sh, which needs network (or MASTRA_CLI_TGZ=<tarball>)
# and never runs inside Cargo. No service unit is installed, enabled or restarted.
set -euo pipefail

root=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
die() { printf 'package-native: %s\n' "$*" >&2; exit 1; }

prefix=""
bin=""
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift 2 ;;
    --bin) [ $# -ge 2 ] || die "--bin needs a path"; bin="$2"; shift 2 ;;
    -h|--help) sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$prefix" ] || die "--prefix is required"
[ -n "$bin" ] || die "--bin is required"
[ -f "$bin" ] && [ -x "$bin" ] || die "$bin is not an executable file"

install -d -m 0755 -- "$prefix/bin"
install -m 0755 -- "$bin" "$prefix/bin/dev"
"$root/scripts/build-studio-assets.sh" --out "$prefix/share/scarlett/studio"
printf 'packaged %s\n' "$prefix/bin/dev"
