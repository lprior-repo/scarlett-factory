#!/usr/bin/env bash
# Turns a recorded oracle (oracle.mjs output) into the committed fixture the Rust parity test reads.
# Usage: normalize.sh RECORDED.json > recorded-normalized.json
# Workspace and outside paths become @WS@ and @OUTSIDE@. Bodies over 64 KiB keep only length and sha256
# of the exact bytes the route returned (computed here, not from the recording's re-encoded string).
set -euo pipefail
rec=${1:?usage: normalize.sh RECORDED.json}
ws=$(jq -r .workspace "$rec")
out=$(jq -r .outside "$rec")
digests=$(mktemp)
trap 'rm -f "$digests"' EXIT
while IFS= read -r path; do
	body=$(mktemp)
	jq -j --arg p "$path" '.cases[] | select(.path == $p) | .route.body.content' "$rec" >"$body"
	printf '%s\t%s\t%s\n' "$path" "$(wc -c <"$body")" "$(sha256sum "$body" | cut -d' ' -f1)" >>"$digests"
	rm -f "$body"
done < <(jq -r '.cases[] | select((.route.body.content? | type) == "string" and (.route.body.content | utf8bytelength) > 65536) | .path' "$rec")
jq -R -s 'split("\n") | map(select(length > 0) | split("\t") | {key: .[0], value: {length: (.[1] | tonumber), sha256: .[2]}}) | from_entries' "$digests" >"$digests.json"
jq --slurpfile big "$digests.json" --arg ws "$ws" --arg out "$out" '
	def scrub: if type == "string" then gsub($ws; "@WS@") | gsub($out; "@OUTSIDE@") else . end;
	def walk(f): if type == "object" then with_entries(.value |= walk(f)) elif type == "array" then map(walk(f)) else f end;
	.cases | map(
		. as $c
		| {path: .path, status: .route.status,
		   body: (if (.route.body.content | type) == "string" and (.route.body.content | utf8bytelength) > 65536
		          then {path: .route.body.path, content: $big[0][$c.path]}
		          else .route.body end) | walk(scrub)}
	)' "$rec"
rm -f "$digests.json"
