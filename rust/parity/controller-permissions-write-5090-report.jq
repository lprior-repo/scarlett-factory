def comparable:
  map(select(.name | startswith("create_") | not) | {key: .name, value: [.status, (.body | tostring)]})
  | from_entries;
def original: $first[0].rows | comparable;
def native: ($native[0].rows // []) | comparable;
{
  first: $first[0].rows,
  restarted: $restarted[0].rows,
  seeded: $seeded[0],
  persisted: $persisted[0],
  native: ($native[0].rows // null),
  mismatches: [
    native | to_entries[] as $n
    | original[$n.key] as $o
    | select($o != $n.value)
    | $n.key
  ],
  "rulesMismatches": [
    ($firstRules[0] // [])[] as $f
    | ($nativeRules[0] // [])[] as $n
    | select($f.id == $n.id)
    | select($f.metadata != $n.metadata)
    | $f.id
  ],
  "firstRules": ($firstRules[0] // []),
  "nativeRules": ($nativeRules[0] // []),
  "seededSessions": ($seededSessions[0] // []),
  "persistedSessions": ($persistedSessions[0] // []),
}