#!/usr/bin/env bash
# Usage: PGVECTOR_PREFIX=<destdir-of-pgvector-install> pg-lab-run.sh <command...>
#
# Runs <command...> inside a network namespace with a throwaway PostgreSQL 18
# cluster on 127.0.0.1:54339 that has pgvector loaded from PGVECTOR_PREFIX (a
# DESTDIR from `make install`). The command gets PG_URL pointing at a fresh
# database and PG_RUN as its scratch directory. No root needed: PostgreSQL 18
# reads extra extension paths from GUCs.
set -euo pipefail
: "${PGVECTOR_PREFIX:?set PGVECTOR_PREFIX to the pgvector DESTDIR}"
prefix=$(realpath "$PGVECTOR_PREFIX")
[ -f "$prefix/usr/share/postgresql/extension/vector.control" ] || { echo "no vector.control under $prefix" >&2; exit 1; }
run=$(mktemp -d "$HOME/.cache/tmp/pglab.XXXXXX")
mkdir -p "$run/home"
cat >"$run/inner.sh" <<'INNER'
set -euo pipefail
initdb -D "$PG_RUN/pg" --auth=trust --username=factory --no-locale --encoding=UTF8 >/dev/null
mkdir -p "$PG_RUN/sock"
# postgresql.conf, not `pg_ctl -o`: pg_ctl runs its options through a shell, which would eat $system/$libdir.
cat >>"$PG_RUN/pg/postgresql.conf" <<CONF
listen_addresses = '127.0.0.1'
port = 54339
unix_socket_directories = '$PG_RUN/sock'
extension_control_path = '\$system:$PGVECTOR_PREFIX/usr/share/postgresql'
dynamic_library_path = '\$libdir:$PGVECTOR_PREFIX/usr/lib/postgresql'
CONF
pg_ctl -D "$PG_RUN/pg" -w -t 30 -l "$PG_RUN/pg.log" start >/dev/null
trap 'pg_ctl -D "$PG_RUN/pg" -w stop -m fast >/dev/null 2>&1 || true' EXIT
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_pg_workflow_test
export PG_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test
export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes
export SCARLETT_PG_WORKFLOW_TEST_URL="$PG_URL"
"$@"
INNER
bwrap --unshare-net --die-with-parent --ro-bind / / --bind "$run" "$run" \
  --bind /cache/cargo-shared /cache/cargo-shared --bind "$HOME/.rustup" "$HOME/.rustup" \
  --proc /proc --dev /dev --setenv PG_RUN "$run" --setenv PGVECTOR_PREFIX "$prefix" \
  --setenv HOME "$HOME" --setenv TMPDIR "$run/home" --setenv CARGO_HOME /cache/cargo-shared \
  --setenv RUSTC_WRAPPER "" --setenv CARGO_NET_OFFLINE true \
  --setenv PATH "$PATH" \
  bash "$run/inner.sh" "$@"
rc=$?
rm -rf "$run"
exit $rc
