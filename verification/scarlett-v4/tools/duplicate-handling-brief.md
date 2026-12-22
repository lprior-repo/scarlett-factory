# Verify duplicate-request handling of HTTP operations

Repository: externally preserved upstream source archive at 42db5275. Read-only: never edit, build or run anything there.

Each operation in your batch claims one of:
- `request_id`: the handler reads a client-supplied request ID or idempotency key and, when the same ID is sent
  again, returns the stored result without a second effect.
- `natural_key`: the handler creates or binds a resource keyed by a client or natural identifier (name, slug,
  external id, composite key); a repeat with the same key updates or returns the existing one (upsert, ON CONFLICT,
  lookup-then-insert) or is rejected with 409. It never adds a second resource for the same key.

Open the handler (file:line) and follow it to the storage write. Decide what the code actually does when the same
request is sent twice, and classify it as one of: `request_id`, `natural_key`, `idempotent` (repeat leaves the same
state with no key), `none` (a repeat adds a second effect), or `safe` (no effect at all).
Be strict: a run ID that is only rejected while a run is active, an ID used only for cancellation, or a UUID the
server generates does not make `request_id`. A key that is optional counts only when present: then say
`natural_key` and name the condition in `note`.

Write YAML to the output path you are given, one entry per operation:

```yaml
- id: <operation id>
  claimed: <claimed value>
  actual: request_id | natural_key | idempotent | none | safe
  key: <the field or columns that dedupe, or none>
  evidence: <path>:<line> and one sentence
  note: <optional, one sentence>
```

Cite only lines you opened. If you cannot follow it, set actual to `unknown` and say why. Reply with one line: the
output path and how many entries differ from the claim.
