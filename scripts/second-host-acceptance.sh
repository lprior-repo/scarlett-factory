#!/usr/bin/env bash
set -euo pipefail
CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
umask 077

usage='Usage: second-host-acceptance.sh [publish]'
case "$#" in
  0) ;;
  1) [[ "$1" == publish ]] || { echo "$usage" >&2; exit 2; } ;;
  *) { echo "$usage" >&2; exit 2; } ;;
esac

if (( EUID == 0 )); then
  echo 'refusing to run as root; use an unprivileged account' >&2
  exit 2
fi

for tool in cargo rustup git bwrap gcc cc initdb pg_ctl createdb psql curl systemd-socket-activate jq sha256sum mktemp; do
  command -v "$tool" >/dev/null 2>&1 || { echo "missing tool: $tool" >&2; exit 2; }
done
for path in /usr/bin/gcc /usr/bin/cc /usr/bin/bwrap /usr/bin/git /usr/bin/cat /usr/bin/true; do
  [[ -x "$path" ]] || { echo "missing executable: $path" >&2; exit 2; }
done
[[ -f verification/verified-factory/Cargo.toml && -f Cargo.lock ]] || {
  echo 'run from a complete Scarlett checkout' >&2
  exit 2
}

head="$(git rev-parse --verify HEAD)"
[[ -z "$(git status --porcelain)" ]] || {
  echo 'working tree is not clean; refuse to build acceptance evidence from it' >&2
  exit 2
}

work="$(mktemp -d "${TMPDIR:-/tmp}/scarlett-second-host-XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
export CARGO_TARGET_DIR="$work/target"
unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER SCARLETT_CC_OVERLAY

cargo build --locked -p scarlett-server --bin dev
cargo build --locked -p scarlett-server --example acceptance
cargo build --locked --manifest-path verification/verified-factory/Cargo.toml -p factory-cli

raw="$work/acceptance.json"
set +e
"$CARGO_TARGET_DIR/debug/examples/acceptance" live publish >"$raw"
status=$?
set -e
if (( status != 0 )); then
  echo "acceptance exited $status" >&2
  if [[ -s "$raw" ]]; then jq -c . "$raw" >&2 || cat "$raw" >&2; fi
  exit "$status"
fi

jq -e --arg head "$head" '
  (.schema == "scarlett-local-acceptance-v1")
  and (.passed == true)
  and (.mode == "live")
  and (.proposal == "live")
  and (.tool_requests == "live")
  and (.source_head == $head)
  and ((.lock_blake3 | type) == "string")
  and (.lock_blake3 | test("^[0-9a-f]{64}$"))
  and (.error == null)
  and ((.cases | type) == "array")
  and ((.cases | length) == 1)
  and (.cases[0].case == "publish")
  and (.cases[0].evidence
    | (.mode == "publish")
      and (.execution == "live")
      and (.tool_provider == "local-live")
      and (.published == "passed")
      and (.test == "adds_pair")
      and (.parent == "failed")
      and (.replayed == true)
      and (.conflict_rejected == true)
      and (.model | type == "string" and length > 0))
' "$raw" >/dev/null || {
  echo 'acceptance report failed schema or live-publish verdict checks' >&2
  jq -c . "$raw" >&2 || cat "$raw" >&2
  exit 1
}

if [[ "$(git rev-parse --verify HEAD)" != "$head" ]] || [[ -n "$(git status --porcelain)" ]]; then
  echo 'checkout changed during acceptance' >&2
  exit 1
fi

report_dir=verification/second-host
mkdir -p "$report_dir"
stamp="$(date -u +%Y%m%dT%H%M%S.%NZ)"
host_tag="$(uname -n | tr -c 'A-Za-z0-9._-' '-')"
base="$stamp-$host_tag-live-publish"
report="$report_dir/$base.json"
sidecar="$report_dir/$base.host.json"
if [[ -e "$report" || -e "$sidecar" ]]; then
  echo "refusing to overwrite existing report: $report" >&2
  exit 2
fi

sidecar_tmp="$work/host.json"
jq -n \
  --arg schema 'scarlett-second-host-capture-v1' \
  --arg host "$(uname -n)" \
  --arg kernel "$(uname -sr)" \
  --arg machine "$(uname -m)" \
  --arg user "$(id -un)" \
  --arg captured_at_utc "$stamp" \
  --arg mode 'live' \
  --arg case 'publish' \
  --arg report_file "$base.json" \
  --arg report_sha256 "$(sha256sum "$raw" | cut -d' ' -f1)" \
  --arg source_head "$head" \
  --arg lock_blake3 "$(jq -r '.lock_blake3' "$raw")" \
  '{
    schema: $schema,
    host: $host,
    kernel: $kernel,
    machine: $machine,
    user: $user,
    captured_at_utc: $captured_at_utc,
    mode: $mode,
    case: $case,
    report_file: $report_file,
    report_sha256: $report_sha256,
    source_head: $source_head,
    lock_blake3: $lock_blake3
  }' >"$sidecar_tmp"

set -C
cat "$raw" >"$report"
cat "$sidecar_tmp" >"$sidecar"
set +C

echo "acceptance passed" >&2
echo "report: $report" >&2
echo "sidecar: $sidecar" >&2
echo "operator step: commit both files verbatim to record this host's reproduction" >&2
