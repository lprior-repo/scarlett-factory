#!/usr/bin/env bash
# Run inside a warmed Factory lab's loopback-only namespace.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# < 3 || $# > 4)) || [[ ${4:---intake} != --intake && ${4:---intake} != --catalog ]]; then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR [--intake|--catalog]\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run with only loopback in an isolated network namespace.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
proof=$(mktemp -d "${TMPDIR:-/tmp}/factory-intake-order-replay.XXXXXX")
printf 'Intake order replay: %s\n' "$proof"
export TZ=UTC
unset FACTORY_INTAKE_EVALUATOR SCARLETT_PARITY_NATIVE_ONLY
native=$proof/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

record() {
    mkdir -- "$recording"
    "$recorder" app record "$recording" --name factory-intake-order --http --no-traps \
        --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 "$@" -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

replay() {
    local total
    total=$(jq -s length "$inputs")
    "$recorder" app replay "$recording" --build "$native" --json > "$recording/native.json" || {
        cat -- "$recording/native.json"
        return 1
    }
    jq -e --argjson total "$total" '.total == $total and .passed == .total and .fallback.names == []' \
        "$recording/native.json" >/dev/null
    printf 'PASS %s: %s HTTP cases, zero fallback\n' "${recording##*/}" "$total"
}

reset_held_out() {
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-intake-order-fixtures.sql"
}

snapshot_local_state() {
    # Startup preloads foreign projects in the original; this GET is scoped to local.
    psql "$DATABASE_URL" -XAt -F $'\t' -v ON_ERROR_STOP=1 <<'SQL'
SELECT 'board', to_jsonb(b) - 'id' - 'created_at' - 'updated_at' FROM factory_boards b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id, board_key;
SELECT 'phase', to_jsonb(b) - 'id' FROM factory_board_phases b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id, board_key, position, phase_key;
-- seeded_boards is a membership marker populated from an unordered board scan.
SELECT 'version', (to_jsonb(b) - 'id' - 'updated_at' - 'version') ||
    jsonb_build_object('seeded_boards', CASE WHEN b.seeded_boards IS NOT NULL THEN
        (SELECT COALESCE(jsonb_agg(key ORDER BY key COLLATE "C"), '[]'::jsonb)
         FROM jsonb_array_elements_text(b.seeded_boards) AS keys(key))
    END)
FROM factory_board_definition_versions b
WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id;
SELECT 'order', to_jsonb(b) - 'id' - 'locked_at' FROM factory_intake_route_locks b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id;
SELECT 'route', to_jsonb(b) - 'id' - 'created_at' - 'updated_at' FROM factory_intake_routes b WHERE org_id='local' AND factory_project_id LIKE 'e3100000-%' ORDER BY factory_project_id, position, name;
SQL
}

if [[ ${4:---intake} = --catalog ]]; then
    reset_catalog() {
        reset_held_out
        # The held-out fixture also owns project 009; remove it before the catalog project is inserted.
        psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DELETE FROM factory_work_item_sources WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_board_items WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_work_items WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_intake_routes WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_intake_route_locks WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_board_phases WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_boards WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_board_definition_versions WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000009';
DELETE FROM factory_projects WHERE id = 'e3100000-0000-4000-8000-000000000009';
COMMIT;
SQL
        psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('e3100000-0000-4000-8000-000000000009', 'local', 'local', 'Ordered phase catalog', '2026-01-01', '2026-01-01');
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES (gen_random_uuid(), 'local', 'e3100000-0000-4000-8000-000000000009', 'custom', 'Phase catalog', 0, 1, 'local', '2026-01-01', 'local', '2026-01-01');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner, next_phases, auto_start, exit_tool, tools, outcomes)
SELECT gen_random_uuid(), 'local', 'e3100000-0000-4000-8000-000000000009', 'custom', k, p, n, kind,
       runner::jsonb, moves::jsonb, false, exit_tool::jsonb, tools::jsonb, outcomes::jsonb
FROM (VALUES
    ('open', 0, 'Open', 'resting', NULL, '["doing"]', NULL, NULL, NULL),
    ('10', 1, 'Accepted', 'terminal', NULL, '[]', NULL, NULL, NULL),
    ('2', 2, 'Closed', 'terminal', NULL, '[]', NULL, NULL, NULL),
    ('doing', 3, 'Doing', 'working', '{}', '["10","2","10"]', '{"id":"submit_plan"}', '[]', '[]'),
    ('review', 4, 'Review', 'working', '{"skill":"factory-review","context":"work"}', '["2"]', NULL, NULL, NULL)
) v(k,p,n,kind,runner,moves,exit_tool,tools,outcomes);
COMMIT;
SQL
    }
    snapshot_catalog() {
        snapshot_local_state | awk -F '\t' '$1 ~ /^(board|phase|version)$/ && $2 ~ /e3100000-0000-4000-8000-00000000000[1345679]/'
    }
    inputs=$source_dir/factory-board-catalog-inputs.jsonl
    recording=$proof/board-catalog-cold
    reset_catalog
    record
    cases=$recording/rust/app-cases/http
    jq -e '[.boards[].id] == ["work","alpha","zebra","new"] and .problems == .boards[0].problems' \
        "$cases/catalog-work-and-custom-sidebar-order.body" >/dev/null
    jq -e '[.boards[] | {id, editable}] == [{id:"work",editable:true},{id:"review",editable:false}]' \
        "$cases/catalog-retired-review-active.body" >/dev/null
    jq -e '.boards == []' "$cases/catalog-retired-review-empty.body" >/dev/null
    jq -e '.boards[0] as $board | $board.initialPhase == "open"
        and [$board.phases[].id] == ["2","10","open","doing","review"]
        and $board.flow == {completed:"2",canceled:"10"}
        and $board.phases[3].outcomes == [{key:"10",label:"Accepted",to:"10"},{key:"2",label:"Closed",to:"2"}]
        and $board.phases[3].exitTool == {id:"submit_plan",autoApprove:false}
        and $board.phases[3].context == "work"
        and ($board.problems[0] | contains("review skills only load"))' \
        "$cases/catalog-numeric-keys-and-runner-defaults.body" >/dev/null
    snapshot_catalog > "$recording/original-state.tsv"
    reset_catalog
    replay
    snapshot_catalog > "$recording/native-state.tsv"
    diff -u -- "$recording/original-state.tsv" "$recording/native-state.tsv"
    printf 'PASS persisted board catalog bootstrap from cold state\n'
    recording=$proof/board-catalog-warm
    record
    replay
    exit
fi

inputs=$source_dir/factory-intake-order-inputs.jsonl
recording=$proof/baseline
record
jq -e '.evaluator == "route-list" and .evaluatorSource == "legacy"' \
    "$recording/rust/app-cases/http/order-legacy-sampled-cards.body" >/dev/null
replay

recording=$proof/forced
FACTORY_INTAKE_EVALUATOR=intake-order record
jq -e '.evaluator == "intake-order" and .evaluatorSource == "env" and .projectEvaluator == null' \
    "$recording/rust/app-cases/http/order-legacy-sampled-cards.body" >/dev/null
FACTORY_INTAKE_EVALUATOR=intake-order replay

inputs=$source_dir/factory-intake-order-held-out.jsonl
recording=$proof/held-out
reset_held_out
record
cases=$recording/rust/app-cases/http
jq -e '[.boards[].boardKey] == ["alpha","zebra","new","work"] and .origin == "explicit"
    and .evaluatorSource == "project" and .comparison == {compared:200,differing:200,notRouted:0}' \
    "$cases/order-explicit-catchall-insertion-and-200-limit.body" >/dev/null
jq -e '.boards == [] and .comparison == {compared:1,differing:0,notRouted:1}' \
    "$cases/order-untouched-review-with-terminal-card.body" >/dev/null
jq -e '. == {error:"Project not found"}' "$cases/order-other-organization-board-hidden.body" >/dev/null
snapshot_local_state > "$recording/original-state.tsv"
reset_held_out
replay
snapshot_local_state > "$recording/native-state.tsv"
diff -u -- "$recording/original-state.tsv" "$recording/native-state.tsv"
printf 'PASS persisted intake order, boards, migration markers, and default routes\n'

reset_route_list() {
    reset_held_out
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/factory-intake-route-list-fixtures.sql"
}

inputs=$source_dir/factory-intake-route-list-inputs.jsonl
recording=$proof/route-list-cold
reset_route_list
# Independent boots allocate fresh route IDs and audit timestamps.
record --normalize uuids --normalize timestamps
snapshot_local_state > "$recording/original-state.tsv"
reset_route_list
replay
snapshot_local_state > "$recording/native-state.tsv"
diff -u -- "$recording/original-state.tsv" "$recording/native-state.tsv"
printf 'PASS persisted route list bootstrap from cold state\n'

recording=$proof/route-list-warm
record
cases=$recording/rust/app-cases/http
jq -e '
    .canEdit and ([.intakeRoutes[].position] == ([.intakeRoutes[].position] | sort))
    and ([.intakeRoutes[] | select(.name == "Later move to terminal") | .problems] == [[]])
    and ([.intakeRoutes[] | select(.name == "Later move to unknown board") | .problems]
        == [["Board \"gone\" is not installed in this project."]])
    and ([.intakeRoutes[] | select(.name == "Later move to unknown phase") | .problems]
        == [["Board \"review\" has no phase \"landing\"."]])
    and ([.intakeRoutes[] | select(.name == "Cannot join to terminal") | .problems]
        == [["Phase \"done\" on board \"review\" is terminal; a card a pull request joins can'\''t move there."]])
' "$cases/routes-projection-problems.body" >/dev/null
jq -e '[.intakeRoutes[].target.boardKey] == ["review", "review", "review"]' \
    "$cases/routes-filter-by-owner-not-destination.body" >/dev/null
jq -e '.intakeRoutes | length == 1 and .[0].name == "Filtered custom rule"
    and .[0].on == ["work_item.created"] and .[0].problems == []
    and .[0].when.conditions[0].conditions[0].field == "item.trusted"' \
    "$cases/routes-filter-excludes-malformed-row.body" >/dev/null
jq -e '.intakeRoutes != [] and all(.intakeRoutes[]; .problems == ["Board \"work\" is not installed in this project."])' \
    "$cases/routes-cold-seed-filtered-without-work.body" >/dev/null
cmp "$cases/routes-cold-seed-unfiltered.body" "$cases/routes-cold-after-seed.body"
jq -e '.intakeRoutes == [] and .canEdit' "$cases/routes-limit-128.body" >/dev/null
jq -e '. == {error:"invalid_request",message:"boardKey: Too big: expected string to have <=128 characters"}' \
    "$cases/routes-limit-129.body" >/dev/null
replay
