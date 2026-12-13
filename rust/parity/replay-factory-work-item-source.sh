#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 3)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Usage: %s LAB RUST_ANYTHING CANDIDATE (disposable lab only)\n' "$0" >&2; exit 2
fi
while IFS=: read -r interface _; do
    [[ ! $interface =~ ^[[:space:]]*[^[:space:]]+$ || ${interface//[[:space:]]/} == lo ]] || exit 2
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
source "$source_dir/lib/wait-ready.sh"
lab=$(realpath -e -- "$1") candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/work-item-source-replay.XXXXXX")
printf 'Work item source replay: %s\n' "$root"
mkdir "$root/home"
export HOME="$root/home" TZ=UTC MASTRA_TELEMETRY_DISABLED=1
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=source-card-parity-only
unset GH_TOKEN GITHUB_TOKEN GITHUB_ACCESS_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
port=43897 base=http://127.0.0.1:43897 projects=/web/factory/projects
pid=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() { if [[ -n $pid ]]; then kill -TERM -- "-$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; pid=; fi; }
trap stop EXIT
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$root/native"
chmod +x "$root/native"
start() {
    setsid env HOST=127.0.0.1 PORT="$port" RUST_ANYTHING_FALLBACK_JOURNAL="$root/$mode.journal" "$@" >"$root/$mode.log" 2>&1 &
    pid=$!
    if wait_ready "$base/health" "$pid" --max-time 1; then return; fi
    cat "$root/$mode.log" >&2; return 1
}
post() {
    local label=$1 status=$2 path=$3 body=$4 seen
    seen=$(curl -sS --max-time 8 -H 'Content-Type: application/json' -H "User-Agent: source-parity/$label" \
        -H 'X-Forwarded-For: 192.0.2.90, 192.0.2.91' --data-binary "$body" \
        -o "$root/$mode.$label.json" -w '%{http_code}' "$base$path")
    if [[ $status != "$seen" ]]; then
        printf '%s %s: expected HTTP %s, got %s\n' "$mode" "$label" "$status" "$seen" >&2
        cat "$root/$mode.$label.json" >&2; return 1
    fi
}
version() { sql -c "SELECT version FROM factory_board_versions WHERE org_id='local' AND factory_project_id='$project'"; }
snapshot() {
    sql <<SQL
SELECT jsonb_build_object(
 'boards',(SELECT jsonb_agg(to_jsonb(b)-ARRAY['created_at','updated_at','changed_at'] ORDER BY w.title)
     FROM factory_board_items b JOIN factory_work_items w ON w.id::text=b.work_item_id
     WHERE b.org_id='local' AND b.factory_project_id='$project'),
 'work',(SELECT jsonb_agg(to_jsonb(w)-ARRAY['created_at','updated_at'] ORDER BY title)
     FROM factory_work_items w WHERE org_id='local' AND factory_project_id='$project'),
 'sources',(SELECT jsonb_agg(to_jsonb(s)-ARRAY['created_at','updated_at','synced_at'] ORDER BY source_key)
     FROM factory_work_item_sources s WHERE org_id='local' AND factory_project_id='$project'),
 'ledger',(SELECT jsonb_agg(jsonb_build_object('identity',i.identity,'result',i.result-'transitionId',
     'evaluated',i.created_at=e.created_at,'decisions',(SELECT count(*) FROM factory_deferred_decisions d WHERE d.evaluation_id=e.id::text))
     ORDER BY w.title) FROM factory_rule_ingress i JOIN factory_rule_evaluations e ON e.ingress_id=i.id::text
     JOIN factory_board_items b ON b.id::text=i.result->>'itemId' JOIN factory_work_items w ON w.id::text=b.work_item_id
     WHERE i.org_id='local' AND i.factory_project_id='$project'),
 'audit',(SELECT jsonb_agg(to_jsonb(a)-ARRAY['id','occurred_at'] ORDER BY a.action,a.context->>'userAgent')
     FROM audit_events a WHERE org_id='local' AND factory_project_id='$project' AND action LIKE 'factory.work_item.%'));
SQL
}

for mode in original native; do
    if [[ $mode == original ]]; then start env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev; else start "$root/native"; fi
    post project 201 "$projects" '{"name":"Issue source parity"}'
    project=$(jq -er .project.id "$root/$mode.project.json")
    url="$projects/$project/work-items"
    github=$(jq -cn '{title:"GitHub issue",board:"work",stages:["intake"],metadata:{keep:true,state:"open",githubRepositoryId:410,githubIssueNumber:51,labels:["bug",{name:"triage"}],authorTrusted:false},
        externalSource:{integrationId:"github",type:"issue",externalId:"github:410:issue:51",url:"https://github.com/omp-fixture/repo/issues/51"}}')
    gitlab=$(jq -cn '{title:"GitLab issue",board:"work",metadata:{identifier:"omp/fixture#17",gitlabProjectId:740,gitlabIssueIid:17},
        externalSource:{integrationId:"gitlab",type:"issue",externalId:"gitlab-issue:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiZ2l0bGFiLmV4YW1wbGUiLCJwcm9qZWN0SWQiOiI3NDAiLCJpc3N1ZUlpZCI6MTd9",url:"https://gitlab.example/omp/fixture/-/work_items/17"}}')
    post github 200 "$url" "$github"
    card=$(jq -er .workItem.id "$root/$mode.github.json")
    work=$(jq -er .workItem.workItemId "$root/$mode.github.json")
    jq -e '.workItem|.metadata.cardNumber==null and .metadata.keep and .metadata.authorTrusted==false
        and .workItem.key=="omp-fixture/repo#51" and .workItem.sources[0].labels==["bug","triage"]' "$root/$mode.github.json" >/dev/null
    before=$(version)
    post identical 200 "$url" "$github"
    [[ $(version) != "$before" ]]
    post gitlab 200 "$url" "$gitlab"
    lab_card=$(jq -er .workItem.id "$root/$mode.gitlab.json")
    lab_work=$(jq -er .workItem.workItemId "$root/$mode.gitlab.json")
    jq -e '.workItem.workItem.key=="omp/fixture#17"' "$root/$mode.gitlab.json" >/dev/null
    attached=86000000-0000-4000-8000-000000000098
    sql <<SQL
INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,key,state,labels,metadata,role,revision,created_at,updated_at)
VALUES ('$attached','local','$project','$work','github','github','issue','issue:github:410:issue:52','github:issue:github:410:issue:52','https://github.com/omp-fixture/repo/issues/52','omp-fixture/repo#52','closed','[]','{"sentinel":true}','attached',7,'2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');
UPDATE factory_board_items SET stages='["planning"]', stage_history='[{"stage":"planning","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',revision=5 WHERE id='$card';
SQL
    attached_state=$(sql -c "SELECT to_jsonb(s) FROM factory_work_item_sources s WHERE id='$attached'")
    amend=$(jq -c 'del(.externalSource.url) | .title="Renamed issue" | .description="Description" | .metadata={other:true,state:"closed"}' <<<"$github")
    post amend 200 "$url" "$amend"
    jq -e --arg card "$card" '.workItem|.id==$card and .stages==["planning"] and .revision==6 and .stageHistory==[{stage:"planning",enteredAt:"2026-01-02T00:00:00.000Z",by:"fixture"}]
        and (.metadata|.keep and .other and .state=="closed") and .workItem.key=="#51"
        and (.workItem.sources[0]|.state=="closed" and .revision==2 and .syncedAt!=null)' "$root/$mode.amend.json" >/dev/null
    post absent 200 "$url" "$(jq -c 'del(.metadata)' <<<"$amend")"
    post empty 200 "$url" "$(jq -c '.metadata={}' <<<"$amend")"
    post cleared 200 "$url" "$(jq -c '.metadata=null' <<<"$amend")"
    jq -e '.workItem|.metadata=={} and .workItem.sources[0].metadata==null and .workItem.sources[0].revision==3' "$root/$mode.cleared.json" >/dev/null
    [[ $(sql -c "SELECT to_jsonb(s) FROM factory_work_item_sources s WHERE id='$attached'") == "$attached_state" ]]
    sql -c "DELETE FROM factory_work_item_sources WHERE id='$attached'"

    post other-project 201 "$projects" '{"name":"Isolated issue project"}'
    other=$(jq -er .project.id "$root/$mode.other-project.json")
    post independent 200 "$projects/$other/work-items" "$github"
    other_card=$(jq -er .workItem.id "$root/$mode.independent.json")
    other_work=$(jq -er .workItem.workItemId "$root/$mode.independent.json")
    [[ $other_card != "$card" && $other_work != "$work" ]]
    snapshot >"$root/$mode.before.json"
    before=$(version)
    for key in 51 53; do
        post "invalid-parent-$key" 400 "$url" "$(jq -c --arg parent "$other_card" --arg key "$key" '.parentWorkItemId=$parent | .externalSource.externalId="github:410:issue:"+$key | .title="Must not persist"' <<<"$github")"
        jq -e '. == {error:"invalid_work_item_relation",message:"Related work item not found in this project."}' "$root/$mode.invalid-parent-$key.json" >/dev/null
    done
    [[ $(version) == "$before" ]]
    snapshot >"$root/$mode.after.json"
    cmp "$root/$mode.before.json" "$root/$mode.after.json"

    fresh=$(jq -c '.title="Concurrent issue" | .metadata={keep:true} | .externalSource.externalId="github:410:issue:54"' <<<"$github")
    race() {
        curl -fsS --max-time 8 -H 'Content-Type: application/json' -H 'User-Agent: source-parity/race' \
            -H 'X-Forwarded-For: 192.0.2.90' --data-binary "$fresh" "$base$url" >"$root/$mode.race-$1.json"
    }
    race 1 & first=$!
    race 2 & second=$!
    wait "$first"; wait "$second"
    race_card=$(jq -er .workItem.id "$root/$mode.race-1.json")
    race_work=$(jq -er .workItem.workItemId "$root/$mode.race-1.json")
    [[ $(jq -er .workItem.id "$root/$mode.race-2.json") == "$race_card" ]]
    snapshot >"$root/$mode.storage.json"
    jq -e '(.boards|length)==3 and (.sources|length)==3 and (.ledger|length)==3
        and all(.ledger[]; .evaluated and .decisions==0 and .result.status=="accepted" and .result.stage=="intake")
        and ([.audit[]|select(.context.userAgent=="source-parity/race")|.action]==["factory.work_item.created","factory.work_item.updated"])' "$root/$mode.storage.json" >/dev/null
    curl -fsS --max-time 8 "$base$url?workItemId=$card" >"$root/$mode.read.json"
    jq -e --arg id "$card" '.workItems|length==1 and .[0].id==$id and .[0].stages==["planning"] and .[0].metadata=={}' "$root/$mode.read.json" >/dev/null
    post unsupported 200 "$url" "$(jq -c '.title="Custom integration" | .externalSource.integrationId="unsupported"' <<<"$github")"
    snapshot >"$root/$mode.custom-storage.json"
    custom_card=$(jq -er .workItem.id "$root/$mode.unsupported.json")
    custom_work=$(jq -er .workItem.workItemId "$root/$mode.unsupported.json")
    ids=$(jq -cn --arg cc "$custom_card" --arg cw "$custom_work" --arg project "$project" --arg card "$card" --arg work "$work" --arg gl "$lab_card" --arg gw "$lab_work" \
        --arg other "$other" --arg oc "$other_card" --arg ow "$other_work" --arg rc "$race_card" --arg rw "$race_work" \
        '{($cc):"custom-card",($cw):"custom-work",($project):"project",($card):"github-card",($work):"github-work",($gl):"gitlab-card",($gw):"gitlab-work",($other):"other-project",($oc):"other-card",($ow):"other-work",($rc):"race-card",($rw):"race-work"}')
    for label in github identical gitlab amend absent empty cleared independent storage unsupported custom-storage invalid-parent-51 invalid-parent-53; do
        jq -cS --argjson ids "$ids" 'walk(if type=="object" then del(.createdAt,.updatedAt,.changedAt,.enteredAt,.syncedAt)
            elif type=="string" then ($ids[.] // (if startswith("work-item:") then (split(":") | "work-item:"+$ids[.[1]]+":"+.[2]) else . end)) else . end)' \
            "$root/$mode.$label.json" >"$root/$mode.$label.normalized"
    done
    if [[ $mode == native ]]; then
        [[ ! -s $root/native.journal ]]
    fi
    stop
    sql -c "DELETE FROM factory_work_item_sources WHERE id='$attached'"
done
for label in github identical gitlab amend absent empty cleared independent storage unsupported custom-storage invalid-parent-51 invalid-parent-53; do
    diff -u "$root/original.$label.normalized" "$root/native.$label.normalized"
done
printf 'Issue filing, source reuse, storage, audit, scoped identity, concurrent filing, and rollback matched: %s\n' "$root"
