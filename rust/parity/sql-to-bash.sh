#!/usr/bin/env bash
# Convert one rust/parity/<name>.sql fixture into rust/parity/sql/<name>.sh.
#
# The library defines `<name>_sql() { cat <<'SQL' ... SQL; }` with the statements
# verbatim. Callers of the form `-f "$DIR/<name>.sql"` are rewritten to
# `-f <(. "$DIR/sql/<name>.sh"; <name>_sql)`. The .sql file is then removed.
#
# Refuses (exit 3, nothing written) when:
#   - a caller in SKIP_CALLERS references the file (owned by another agent right now),
#   - a non-shell file (.rs, .md, ...) references it,
#   - a shell caller references it in a form that cannot be rewritten to `-f`.
#
# Usage: rust/parity/sql-to-bash.sh rust/parity/<name>.sql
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

# Every file that mentions the fixture by name, other than the fixture itself and
# other .sql files (those mention it only in comments).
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
    # shellcheck disable=SC2053
    if [[ $rel == $pat ]]; then
      RC=3 die "$rel is a skipped caller (owned elsewhere); leaving $base.sql"
    fi
  done
done

# Rewrite into temp files first; only commit the rewrite if nothing is left behind.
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

# Build the library. The heredoc delimiter must not occur as a line of the SQL.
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

# Byte-check the library against the source before deleting anything.
if ! diff <(. "$lib"; "$name") "$sql" >/dev/null; then
  RC=6 die "library does not reproduce $base.sql; nothing deleted"
fi

for ref in "${refs[@]}"; do
  rel=${ref#"$parity_dir"/}
  cp -- "$tmp/$rel" "$ref"
done
rm -- "$sql"
printf 'converted %s -> sql/%s.sh (%d caller file(s) rewritten)\n' "$base.sql" "$base" "${#refs[@]}"
