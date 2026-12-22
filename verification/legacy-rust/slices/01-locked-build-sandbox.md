# Slice 01: locked Rust build in a typed sandbox

- Source SHA: `a42778ba7be1fb6ffc0d4ba6ebe9bb163d2c7e88` (origin/main, fetched 2026-12-09; PR #2's `c82e1e55` is an ancestor, already merged)
- Worktree: `/home/lewis/src/isoloated/slice-01-locked-build-sandbox`, branch `slice/01-locked-build-sandbox`
- Owner: 5090 author pool
- Gap: there is no sandboxed job runner and no Rig client. `rust/` has no `bubblewrap`, `cap-std`, `landlock`, or `rig-core` dependency, and `scarlett-sandbox` is 498 lines of release/retirement logic only.
- Original anchor: `rust-anything analyze` on `dist/sandbox` reports 10 units / 894 LOC, including shipped `sandbox/local-factory-sandbox.js` (45 LOC, ready) alongside `sandbox-env.js` (90), `sandbox-env-cache.js` (119), `context-sandboxes.js` (97), and `callback-factory-sandbox.js` (13). Characterization from that source: `create(ctx)` returns `LocalSandbox { id: sessionId, timeout: 30000, workingDirectory: join(root, sessionId), env: hostEnv() }`, where `root` is `SCARLETTCODE_LOCAL_SANDBOX_ROOT` or `~/.scarlettcode/web/sandboxes`, and `hostEnv()` allows exactly HOME, USER, LOGNAME, SHELL, TMPDIR, LANG, LC_ALL, TERM, TZ, GIT_EXEC_PATH, GIT_TEMPLATE_DIR, SSL_CERT_FILE, SSL_CERT_DIR. The package-level analyze count (1 unit) is not used as an absence claim.
- Fallback state: unchanged. Nothing in `rust/app` is rewired; the existing original proxy stays until replay evidence exists.
- Recording status: `rust-anything bridge <dist/sandbox> local-factory-sandbox.js` exits 1 with `unit 'local-factory-sandbox.js' exports no functions; bridge a unit with an exported function API`; the shipped unit exports the `LocalFactorySandbox` class only, so it cannot be bridged directly. The sibling function unit `sandbox-env.js` was bridged and recorded in `rust/sandbox-env-rs`: 228/228 exact cases (`rust-anything diff` exit 0, `gate` 21/21). That satisfies the recordable-unit condition for this slice; the `LocalFactorySandbox` class behavior remains covered by the slice-2 boot/replay path.
- Acceptance:
  1. `cargo test --locked` builds and runs in `rust/factory-sandbox`.
  2. One Rig tool call, against `http://127.0.0.1:11001/v1` with model `qwen4-35b-a3b`, emits `run_cargo_test` and the sandbox returns a real cargo-test outcome for an assigned package.
  3. Assigned worktree files are readable; a sentinel in an unmounted disposable directory and `$HOME` are not.
  4. Outbound network is unavailable inside the sandbox.
  5. Relative, `..`, absolute-outside, and symlink-escaping paths are refused.
  6. Cancellation kills the process group and leaves no children.

## Verified evidence (2026-12-10)

- `rust/factory-sandbox` `cargo test --locked` with `SCARLETT_CARGO_VENDOR=/tmp/factory-sandbox-vendor`: 21 unit + 6 acceptance tests pass (~55 s). Acceptance covers the locked build, sentinel and `$HOME` hidden, network denied, cancellation with no surviving process-group member, and path escapes refused.
- `rust/factory-turn` `cargo test --locked` with the nightly-2026-04-27 toolchain: 93 tests pass, including `tests/sandbox_runner_cancel.rs` (live `run_cargo_test` cancelled through the `ToolRunner` seam; no survivors in `/proc`).
- Rig smoke (`rust/factory-rig`, toolchain 1.97.1): one tool call to `http://127.0.0.1:11001/v1` (`qwen4-35b-a3b`) emitted `run_cargo_test` with `{"package":"factory-sandbox","filter":"bwrap::tests"}`, the sandbox returned `succeeded` exit 0, and the in-sandbox run reported `7 passed; 14 filtered out` (13.1 s). Receipt: `/tmp/rig-smoke-real.json`.
- Vendor staging: the supervisor no longer runs `cargo vendor`. It parses the worktree `Cargo.lock`, keeps only `registry+` packages, validates names/versions, copies exactly those directories from `$SCARLETT_CARGO_VENDOR` into the private job temp, and writes `vendored-sources` into the job `CARGO_HOME`. Missing or unsafe entries fail closed. No host path is bound into bwrap.
- Adversarial break: in a `/tmp` copy, disabling the descendant check in `Scope::validate` made 4 path tests fail (sibling prefix, symlink escape, outside cwd, temp-root containment).
- Reviewer verdicts: sandbox-env port PASS (228/228, independent rerun); loopback wire PASS; replay-db PASS with a fixed failure-path leak (Drop guard now stops the postmaster); replay-runner BLOCK fixed (durable-row comparison across restart, intake deadline, process-group kill).
- Capacity remedy: the 3090 endpoint briefly returned 503 `Loading model` while the 35B model loaded against 22.9/24.5 GiB. Remedy applied: one request in flight per endpoint, scoped file reads instead of repo scans, retry after the load settles. Independent 3090 review of 48bca18 was requested under that remedy; the earlier substitution note is retracted so verdicts come from 3090 reviewers only.