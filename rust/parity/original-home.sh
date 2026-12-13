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
