#!/usr/bin/env bash
set -Eeuo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
gate="$repo/scripts/release-gate-rescued.sh"
landing="$repo/scripts/land-rescued.sh"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/scarlett-rescued-gate-test.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT

wt="$tmp/repo"
remote="$tmp/remote.git"
git init -q --bare "$remote"
mkdir -p "$wt/scripts"
git -C "$wt" init -q
git -C "$wt" config user.email test@example.com
git -C "$wt" config user.name Test
cp "$gate" "$wt/scripts/release-gate-rescued.sh"
cp "$landing" "$wt/scripts/land-rescued.sh"
cat > "$wt/scripts/release-gate.sh" <<'E'
#!/usr/bin/env bash
stage=${1:?}
printf '%s\n' "$stage" >> "${GATE_LOG:?}"
[[ "$stage" == "${GATE_FAIL:-none}" ]] && exit 1
if [[ -n "${GATE_MOVE_HEAD:-}" ]]; then
  git commit -q --allow-empty -m moved
fi
exit 0
E
chmod +x "$wt/scripts/release-gate.sh" "$wt/scripts/release-gate-rescued.sh" "$wt/scripts/land-rescued.sh"

printf 'base\n' > "$wt/README.md"
mkdir -p "$wt/migrations"
printf 'base\n' > "$wt/migrations/old.sql"
git -C "$wt" add -A
git -C "$wt" commit -qm base
git -C "$wt" remote add origin "$remote"
git -C "$wt" push -q origin HEAD:refs/heads/main
base=$(git -C "$wt" rev-parse HEAD)

rescue_commit() {
  local name=$1
  shift
  git -C "$wt" checkout -q -B "$name" "$base"
  mkdir -p "$wt/$(dirname "$1")"
  printf '%s\n' "$name" > "$wt/$1"
  git -C "$wt" add -A
  git -C "$wt" commit -qm "reaper: rescue working-tree changes from $name"
  git -C "$wt" rev-parse HEAD
}

stages() {
  git -C "$wt" checkout -q "$1"
  git -C "$wt" reset -q --hard "$1"
  GATE_LOG="$tmp/log" bash "$wt/scripts/release-gate-rescued.sh" --print-stages "$1" "$base" | tr '\n' ' '
}

web=$(rescue_commit web crates/scarlett-web/src/board.rs)
[[ "$(stages "$web")" == 'crates web-wasm board-browser ' ]] || { echo "web stages: $(stages "$web")" >&2; exit 1; }

server=$(rescue_commit server crates/scarlett-runtime/src/boards/landing.rs)
[[ "$(stages "$server")" == 'crates database ' ]] || { echo "server stages: $(stages "$server")" >&2; exit 1; }

core=$(rescue_commit core crates/scarlett-core/src/lib.rs)
[[ "$(stages "$core")" == 'crates ' ]] || { echo "core stages: $(stages "$core")" >&2; exit 1; }

migration=$(rescue_commit migration migrations/new.sql)
[[ "$(stages "$migration")" == 'database postgres-safety ' ]] || { echo "migration stages: $(stages "$migration")" >&2; exit 1; }

browser=$(rescue_commit browser crates/scarlett-server/tests/board_browser.rs)
[[ "$(stages "$browser")" == 'crates board-browser ' ]] || { echo "browser stages: $(stages "$browser")" >&2; exit 1; }

script=$(rescue_commit script scripts/release-gate.sh)
[[ "$(stages "$script")" == 'tools ' ]] || { echo "script stages: $(stages "$script")" >&2; exit 1; }

spaced=$(rescue_commit spaced 'crates/scarlett-web/src/a b.rs')
[[ "$(stages "$spaced")" == 'crates web-wasm board-browser ' ]] || { echo "spaced stages: $(stages "$spaced")" >&2; exit 1; }

git -C "$wt" checkout -q -B renamed "$base"
git -C "$wt" mv migrations/old.sql crates/scarlett-core-old.sql 2>/dev/null || {
  mkdir -p "$wt/crates"
  git -C "$wt" mv migrations/old.sql crates/old.sql
}
git -C "$wt" commit -qm 'reaper: rescue working-tree changes from renamed'
renamed=$(git -C "$wt" rev-parse HEAD)
[[ "$(stages "$renamed")" == 'crates database postgres-safety ' ]] || { echo "rename stages: $(stages "$renamed")" >&2; exit 1; }

git -C "$wt" checkout -q -B unknown "$base"
mkdir -p "$wt/notes"
printf 'x\n' > "$wt/notes/odd.xyz"
git -C "$wt" add notes/odd.xyz
git -C "$wt" commit -qm 'reaper: rescue working-tree changes from unknown'
unknown=$(git -C "$wt" rev-parse HEAD)
[[ "$(stages "$unknown")" == 'tools crates web-wasm database postgres-safety board-browser ' ]] || {
  echo "unknown path must require every stage: $(stages "$unknown")" >&2
  exit 1
}

git -C "$wt" checkout -q -B mixed "$unknown"
mkdir -p "$wt/crates/scarlett-web/src" "$wt/migrations"
printf 'mixed\n' > "$wt/crates/scarlett-web/src/board.rs"
printf 'mixed\n' > "$wt/migrations/new.sql"
git -C "$wt" add crates/scarlett-web/src/board.rs migrations/new.sql
git -C "$wt" commit -qm 'reaper: rescue working-tree changes from mixed'
mixed=$(git -C "$wt" rev-parse HEAD)
[[ "$(stages "$mixed")" == 'tools crates web-wasm database postgres-safety board-browser ' ]] || {
  echo "unknown plus recognized paths must list each stage once: $(stages "$mixed")" >&2
  exit 1
}

git -C "$wt" checkout -q "$migration"
git -C "$wt" reset -q --hard "$migration"
: > "$tmp/log"
GATE_LOG="$tmp/log" bash "$wt/scripts/release-gate-rescued.sh" "$migration" "$base" >/dev/null
[[ "$(cat "$tmp/log")" == $'database\npostgres-safety' ]] || {
  echo "executed stages: $(cat "$tmp/log")" >&2
  exit 1
}

: > "$tmp/log"
if GATE_LOG="$tmp/log" GATE_FAIL=postgres-safety bash "$wt/scripts/release-gate-rescued.sh" "$migration" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'a failed required stage must block the rescued landing' >&2
  exit 1
fi
grep -q 'rescued landing blocked by release gate: postgres-safety' "$tmp/err"
[[ "$(cat "$tmp/log")" == $'database\npostgres-safety' ]] || {
  echo "failing run stopped early: $(cat "$tmp/log")" >&2
  exit 1
}

if bash "$wt/scripts/release-gate-rescued.sh" no-such-ref "$base" >/dev/null 2>&1; then
  echo 'unknown head must fail' >&2
  exit 1
fi

git -C "$wt" checkout -q "$web"
git -C "$wt" reset -q --hard "$web"
: > "$tmp/log"
if GATE_LOG="$tmp/log" bash "$wt/scripts/release-gate-rescued.sh" "$migration" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'checkout not pinned to supplied head must block' >&2
  exit 1
fi
grep -q 'is not supplied head' "$tmp/err"
[[ ! -s "$tmp/log" ]] || { echo 'mismatched checkout still ran a stage' >&2; exit 1; }

printf 'dirty\n' >> "$wt/README.md"
if GATE_LOG="$tmp/log" bash "$wt/scripts/release-gate-rescued.sh" "$web" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'dirty checkout must block' >&2
  exit 1
fi
grep -q 'not clean' "$tmp/err"
git -C "$wt" checkout -q -- README.md

mkdir -p "$tmp/bin"
cat > "$tmp/bin/git" <<E
#!/usr/bin/env bash
for a in "\$@"; do
  [[ "\$a" == "diff" ]] && exit 1
done
exec "$(command -v git)" "\$@"
E
chmod +x "$tmp/bin/git"
if PATH="$tmp/bin:$PATH" GATE_LOG="$tmp/log" bash "$wt/scripts/release-gate-rescued.sh" "$web" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'diff failure must block' >&2
  exit 1
fi
grep -q 'cannot diff' "$tmp/err"

git -C "$wt" checkout -q "$web"
git -C "$wt" reset -q --hard "$web"
: > "$tmp/log"
if GATE_LOG="$tmp/log" GATE_MOVE_HEAD=1 bash "$wt/scripts/release-gate-rescued.sh" "$web" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'checkout moving after stage must block' >&2
  exit 1
fi
grep -q 'not supplied head' "$tmp/err"
git -C "$wt" reset -q --hard "$web"

git -C "$wt" checkout -q "$migration"
git -C "$wt" reset -q --hard "$migration"
: > "$tmp/log"
LAND_DRY_RUN=1 LAND_REMOTE=origin GATE_LOG="$tmp/log" bash "$wt/scripts/land-rescued.sh" "$migration" "$base" >"$tmp/out" 2>"$tmp/err"
grep -q "would push $migration" "$tmp/out"
[[ "$(git -C "$remote" rev-parse refs/heads/main)" == "$base" ]] || {
  echo 'dry run must not push' >&2
  exit 1
}

: > "$tmp/log"
if GATE_LOG="$tmp/log" GATE_FAIL=database bash "$wt/scripts/land-rescued.sh" "$migration" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'land-rescued must not push when a stage fails' >&2
  exit 1
fi
[[ "$(git -C "$remote" rev-parse refs/heads/main)" == "$base" ]] || {
  echo 'failed gate pushed to remote' >&2
  exit 1
}

git -C "$wt" checkout -q "$server"
git -C "$wt" reset -q --hard "$server"
if GATE_LOG="$tmp/log" bash "$wt/scripts/land-rescued.sh" "$web" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'land-rescued must refuse checkout not at tested head' >&2
  exit 1
fi
[[ "$(git -C "$remote" rev-parse refs/heads/main)" == "$base" ]] || {
  echo 'mismatched landing pushed' >&2
  exit 1
}

git -C "$wt" checkout -q "$web"
git -C "$wt" reset -q --hard "$web"
: > "$tmp/log"
GATE_LOG="$tmp/log" LAND_REMOTE=origin bash "$wt/scripts/land-rescued.sh" "$web" "$base" >"$tmp/out" 2>"$tmp/err"
[[ "$(git -C "$remote" rev-parse refs/heads/main)" == "$web" ]] || {
  echo 'landing did not push tested SHA' >&2
  exit 1
}

git -C "$wt" checkout -q -B ahead "$web"
git -C "$wt" commit -q --allow-empty -m 'remote moved'
ahead=$(git -C "$wt" rev-parse HEAD)
git -C "$wt" push -q origin "$ahead:refs/heads/main"
git -C "$wt" checkout -q "$migration"
git -C "$wt" reset -q --hard "$migration"
if GATE_LOG="$tmp/log" LAND_REMOTE=origin bash "$wt/scripts/land-rescued.sh" "$migration" "$base" >"$tmp/out" 2>"$tmp/err"; then
  echo 'fast-forward guard must reject a moved remote' >&2
  exit 1
fi
[[ "$(git -C "$remote" rev-parse refs/heads/main)" == "$ahead" ]] || {
  echo 'moved remote was overwritten' >&2
  exit 1
}

known_parts=$(sed -n 's/^# Usage: release-gate.sh \[\(.*\)\]$/\1/p' "$repo/scripts/release-gate.sh" | tr '|' '\n')
[[ -n "$known_parts" ]] || { echo 'release-gate.sh usage line not found' >&2; exit 1; }
while IFS= read -r stage; do
  grep -qxF "$stage" <<<"$known_parts" || {
    echo "rescued gate names a stage release-gate.sh does not accept: $stage" >&2
    exit 1
  }
done < <(stages "$unknown" | tr ' ' '\n' | grep -v '^$')

echo 'rescued landing gate stage selection and blocking checks passed'
