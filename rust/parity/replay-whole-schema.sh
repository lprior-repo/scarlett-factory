#!/usr/bin/env bash
set -euo pipefail
parity=$(cd "$(dirname "$0")" && pwd)
stage=$(cd "$parity/../.." && pwd)

exec bwrap --unshare-net --unshare-pid --ro-bind / / --tmpfs /tmp --dir /tmp/proof --bind "$stage" /tmp/proof/stage \
  --proc /proc --dev /dev --chdir /tmp/proof \
  /usr/bin/env bash -euo pipefail -c '
    root=/tmp/proof/stage
    pg=/tmp/pg
    rm -rf "$pg"
    mkdir -p "$pg"
    initdb -D "$pg/data" -U schema_check -A trust --no-locale >"$pg/initdb.log"
    pg_ctl -D "$pg/data" -o "-k $pg -p 55439" -l "$pg/server.log" start >/dev/null
    cleanup() { pg_ctl -D "$pg/data" -m fast stop >/dev/null; }
    trap cleanup EXIT
    createdb -h "$pg" -p 55439 -U schema_check original
    createdb -h "$pg" -p 55439 -U schema_check fresh
    psql -h "$pg" -p 55439 -U schema_check -d original -Xq -v ON_ERROR_STOP=1 \
      -c "DROP SCHEMA public CASCADE"
    psql -h "$pg" -p 55439 -U schema_check -d original -Xq -v ON_ERROR_STOP=1 \
      -f /home/lewis/.cache/scarlett-original-bootstrap.r45H15/original-schema.sql
    psql -h "$pg" -p 55439 -U schema_check -d fresh -Xq -v ON_ERROR_STOP=1 \
      -c "DROP SCHEMA public CASCADE; CREATE SCHEMA public"
    psql -h "$pg" -p 55439 -U schema_check -d fresh -Xq -v ON_ERROR_STOP=1 \
      -f "$root/rust/parity/whole-schema.sql"
    pg_dump -h "$pg" -p 55439 -U schema_check -d original --schema-only \
      --no-owner --no-privileges --no-comments >"$pg/original-schema.sql"
    pg_dump -h "$pg" -p 55439 -U schema_check -d fresh --schema-only \
      --no-owner --no-privileges --no-comments >"$pg/fresh-schema.sql"
    sed -E "/^\\\\(un)?restrict [^[:space:]]+$/d" "$pg/original-schema.sql" >"$pg/original-normalized.sql"
    sed -E "/^\\\\(un)?restrict [^[:space:]]+$/d" "$pg/fresh-schema.sql" >"$pg/fresh-normalized.sql"
    if diff -u "$pg/original-normalized.sql" "$pg/fresh-normalized.sql"; then
      printf "Full public schema diff: clean (tables, constraints, indexes, function, trigger).\\n"
    else
      printf "Full public schema diff: FAILED.\\n" >&2
      exit 1
    fi
  '
