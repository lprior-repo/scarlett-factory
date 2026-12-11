#!/usr/bin/env bash
set -euo pipefail

SKIP_CALLERS=(
  run-factory-mastra-api-schedules-http-oracle.sh
  run-factory-intake-catalog-http-oracle.sh
  'replay-board-*.sh'
  'replay-factory-intake-*.sh'
  'record-factory-intake-*.sh'
  replay-factory-decision-list.sh
  replay-attention-receipts.sh
  replay-working-pull-request.sh
  run-factory-mastra-api-datasets-http-oracle.sh
  run-factory-status-voice-http-oracle.sh
  replay-session-mutations.sh
  'run-factory-gitlab*-oracle.sh'
  run-factory-models-http-oracle.sh
  run-factory-model-preferences-http-oracle.sh
  run-factory-model-credential-reads-oracle.sh
)

die() { printf 'sql-to-bash: %s\n' "$*" >&2; exit "${RC:-1}"; }

[[ $# -eq 1 ]] || die "usage: $0 rust/parity/<name>.sql"
sql=$1
[[ $sql == *.sql && -f $sql ]] || die "not a .sql file: $sql"

parity_dir=$(cd -- "$(dirname -- "$sql")" && pwd -P)
base=$(basename -- "$sql" .sql)
name=${base//-/_}_sql
lib="$parity_dir/sql/$base.sh"

mapfile -t all_refs < <(grep -rlF -- "$base.sql" "$parity_dir" --exclude-dir=sql 2>/dev/null || true)
refs=()
for ref in "${all_refs[@]}"; do
  rel=${ref#"$parity_dir"/}
  case $rel in sql/*|*.sql) continue ;; esac
  refs+=("$ref")
done

for ref in "${refs[@]}"; do
  rel=${ref#"$parity_dir"/}
  case $rel in
    *.sh) ;;
    *) RC=3 die "$rel references $base.sql in a non-shell file; leaving it" ;;
  esac
  for pat in "${SKIP_CALLERS[@]}"; do
    if [[ $rel == $pat ]]; then
      RC=3 die "$rel is a skipped caller (owned elsewhere); leaving $base.sql"
    fi
  done
done

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for ref in "${refs[@]}"; do
  rel=${ref#"$parity_dir"/}
  sed -E "s#-f \"?\\\$\\{?([A-Za-z_]+)\\}?/$base\\.sql\"?#-f <(. \"\$\\1/sql/$base.sh\"; $name)#g" \
    "$ref" >"$tmp/$rel"
  if grep -qF -- "$base.sql" "$tmp/$rel"; then
    RC=4 die "$rel has a $base.sql reference this tool cannot rewrite to -f; leaving it"
  fi
  bash -n "$tmp/$rel"
done

if grep -qx 'SQL' "$sql"; then
  RC=5 die "$base.sql contains a line 'SQL'; cannot use that heredoc delimiter"
fi
mkdir -p "$parity_dir/sql"
{
  printf '# Verbatim SQL from %s.sql. Usage: . sql/%s.sh; %s | psql ...\n' "$base" "$base" "$name"
  printf '%s() {\n  cat <<'"'"'SQL'"'"'\n' "$name"
  cat -- "$sql"
  printf 'SQL\n}\n'
} >"$lib"
bash -n "$lib"

if ! diff <(. "$lib"; "$name") "$sql" >/dev/null; then
  RC=6 die "library does not reproduce $base.sql; nothing deleted"
fi

for ref in "${refs[@]}"; do
  rel=${ref#"$parity_dir"/}
  cp -- "$tmp/$rel" "$ref"
done
rm -- "$sql"
printf 'converted %s -> sql/%s.sh (%d caller file(s) rewritten)\n' "$base.sql" "$base" "${#refs[@]}"
