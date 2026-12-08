# Input: raw text of one oracle JSONL file (jq -Rs). Output: the same text with well-formed OpenAI item and
# response IDs (msg_ or resp_ followed by 20 lowercase hex digits, whole word) replaced by placeholders that keep
# the prefix and shape. Each distinct ID gets its index in order of first appearance, so the same ID stays the same
# placeholder across the file. Anything not exactly that shape is left alone and still differs.
def first_ids: [scan("\\b(?:msg|resp)_[0-9a-f]{20}\\b")]
  | reduce .[] as $id ([]; if any(.[]; . == $id) then . else . + [$id] end);
. as $text
| ($text | first_ids) as $ids
| reduce range(0; $ids | length) as $i ($text;
    gsub("\\b" + $ids[$i] + "\\b";
         ($ids[$i] | split("_")[0]) + "_" + ("00000000000000000000" + (($i + 1) | tostring))[-20:]))
