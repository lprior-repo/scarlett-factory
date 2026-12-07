#!/bin/bash
# Provide an isolated, per-run HOME directory for the original Node app.
# Without this, Mastra's syncGlobalCacheToLocal() copies
# ~/.cache/mastra/provider-registry.json into the lab's package directory,
# breaking later oracles.

original_home() {
    local d
    d=$(mktemp -d "${TMPDIR:-/tmp}/original-home.XXXXXX")
    printf '%s' "$d"
}