#!/bin/bash

original_home() {
    local d
    d=$(mktemp -d "${TMPDIR:-/tmp}/original-home.XXXXXX")
    printf '%s' "$d"
}