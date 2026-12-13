#!/bin/bash

original_home() {
    local d
    d=$(mktemp -d "${TMPDIR:-/tmp}/original-home.XXXXXX")
    printf '%s' "$d"
}
copy_factory_index() {
    local index=$1/src/mastra/public/factory/index.html
    [[ -f $index ]] || index=$1/node_modules/mastra/dist/factory/index.html
    cp -- "$index" "$2"
}

original_ready_seconds=120

record_original_http() {
    local recorder=$1 lab=$2 recording=$3 name=$4 inputs=$5
    shift 5
    "$recorder" app record "$recording" --name "$name" --http --no-traps --inputs "$inputs" \
        --ready 'GET /health' --ready-timeout "$original_ready_seconds" -- env "$@" HOME="$ORIGINAL_HOME" \
        MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
}

start_intake_server() {
    local log=$1 base=$2 attempts=200 i
    shift 2
    if (( $# == 0 )); then
        attempts=$((original_ready_seconds * 10))
        set -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    fi
    PORT=${base##*:} setsid "$@" > "$log" 2>&1 &
    server=$!
    for ((i=0; i<attempts; i++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" 2>/dev/null || break
        sleep .1
    done
    cat "$log" >&2
    return 1
}
