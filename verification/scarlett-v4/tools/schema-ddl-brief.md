# Sweep: which HTTP operations run schema DDL while serving a request

Repository: externally preserved upstream source archive at 42db5275. Read-only: never edit, build or run anything there.

Your file list names Rust files that contain schema DDL (CREATE TABLE/INDEX IF NOT EXISTS, ALTER TABLE).
For each file:

1. Find every function that executes that DDL, directly or through a local helper (often named ensure_*, init_*,
   ready*, migrate*, schema*). Note whether it is guarded so it runs once per process (OnceCell, OnceLock, Once,
   a static AtomicBool, a `ready` flag) or runs on every call.
2. Find the callers of those functions with `grep -rn '<fn name>' crates/` and follow callers upward until you reach
   either startup code (main.rs, server boot, app state construction) or an HTTP handler. Handler files are under
   crates/scarlett-server/src/api/. Map a handler to operations with ./http/ddl/operations.json
   (fields id, method, path, handler = file:line of the handler entry point).
3. Report only operations whose request path can execute the DDL. Startup-only DDL is not a finding.

Write YAML to the output path you are given:

```yaml
- ddl_function: <path>:<line> <fn name>
  runs: once_per_process | every_call | unknown
  reached_from_startup: true | false
  operations:          # ids from operations.json; empty if none
  - id: <operation id>
    method: <GET/POST/...>
    call_chain: <handler fn> -> ... -> <ddl fn>, with path:line for each hop you opened
```

Cite only lines you opened. If a call chain is not confirmed, leave the operation out and add `note:` saying what
you could not trace. Then reply with one line: the output path and the number of operations found.
