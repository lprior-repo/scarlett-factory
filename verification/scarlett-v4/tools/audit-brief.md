# Independent audit of HTTP operation contracts

You are auditing a classification of HTTP handlers in the Rust repository at the historical source baseline.
Source files and original evidence are preserved in the external upstream archive at commit 42db5275. Do not modify it.

Your batch file lists 20 operations. For each one, open the cited `handler` file and line, follow the
handler into the functions it calls (storage writes, SQL, file writes, HTTP calls to other services, process spawns),
and decide independently whether each claim is right:

- `mutates`: does a successful call change any durable state (database row, file, config, in-memory registry that
  outlives the request, an external system)? Opening a stream or reading is not a mutation. Writing a cache that only
  memoizes a read does not count; say so in the note if you see one.
- `kind`: read, list, create, update, delete, action or stream.
- `effects`: are the listed effects present, and is any effect missing (especially external effects such as Git
  pushes, provider calls, webhooks, emails, or DDL like CREATE TABLE)?
- `idempotency`: safe (no effect), idempotent (repeat leaves the same state), natural_key (create keyed by a client or
  natural identifier, upsert or conflict), request_id (dedupe by a request ID), or none.
- `gate.as_built`: `public` means reachable without the local-caller check. Do not re-derive this: routing is decided
  elsewhere. Only flag it if the handler itself documents a different exposure.

Write your answer as YAML to the output path you are given, exactly in this form, one entry per operation, all 20:

```yaml
- id: <operation id>
  verdict: agree | disagree | unsure
  field_issues:            # empty list when verdict is agree
  - field: mutates | kind | effects | idempotency | preconditions | postconditions
    claimed: <value in the batch>
    actual: <what the code does>
    evidence: <path>:<line> and one sentence
  note: <one sentence, optional>
```

Rules: cite only lines you opened. If you cannot find or follow the handler, use `unsure` and say why. Do not guess.
Be skeptical: the classification was produced by other agents and may be wrong. Finish all 20, then reply with one
line: the output path and counts of agree, disagree and unsure.
