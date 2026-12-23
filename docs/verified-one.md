# Scarlett • End-to-end acceptance

Run only with an unprivileged Linux account, a disposable database and the trusted addition fixture. The driver uses the first advertised tool-capable model at `http://127.0.0.1:11001/v1/models`. Keep each extraction private. No external Git write is part of acceptance.

## Final step

From the extracted kit after the build, run the following command.

```bash
bash scarlett.sh final
```

This starts the evaluation service and its database if needed. The first check asks the real model for a Cargo tool call through the Rust controller. The operator driver permits only the expected call and package, checks a passing case, and requires a completed turn with the expected persisted model ID. Failure stops the command.

The second check runs an independent lab. On a source checkout with the same dependencies and binaries already built, use these commands to run just this part.

```bash
export CARGO_TARGET_DIR=/absolute/path/to/your/target
export PATH="/usr/lib/postgresql/17/bin:$PATH"
cargo build --locked -p scarlett-server --bin dev
cargo build --locked -p scarlett-server --example acceptance
cargo build --locked --manifest-path verification/legacy-rust/tools/parity-support/Cargo.toml
bash scripts/verified-one.sh
```

For all eight cases in one invocation, use `"$CARGO_TARGET_DIR/debug/examples/acceptance" live` from the checkout root with the same debug binaries and fixture prerequisites. Use `hybrid` instead to request a live proposal and scripted tool calls. Neither mode falls back to the other. Append one case name to select a single case. On Debian, the driver performs its own preflight and recreates the former wrapper's compiler overlay when `/usr/bin/cc` resolves through `/etc/alternatives`. The Rust driver manages the private database, workers, approvals, independent verification and restart. It stops on failure and writes a JSON verdict to stdout with the checkout HEAD, lockfile digest, timings and case records. HEAD identifies the checkout, not the provenance of prebuilt binaries. Private lab paths go to stderr. This checks guided execution with explicit approvals, not autonomous release.

1. Inspect the local review certificate. Require complete deterministic evidence and zero model reviews. Force the strict reviewer offline and require a rejected certificate. This separately tests reviewer availability handling. The board reviews its configured Verified Factory source files.
2. Create a fresh fixture, pin its Git parent and require the protected adds_pair test to fail. Start PostgreSQL and a loopback Git service. Create a project, work item and model session.
3. Submit the failing Rust source to Qwen through Scarlett and Rig. Require a persisted answer from that model. Accept a narrow expression or matching function, derive a diff and record the expected tree. An invalid answer stops the run.
4. Restart two workers sharing PostgreSQL. The live model requests the four tools; the operator approves intake and checks each tool and its exact arguments on the owning worker before allowing it. `SCARLETT_WITNESS_EXECUTION=scripted` selects a recorded tool sequence for deterministic replay only.
5. Before publication, `dev verify` checks the approved patch against the BLAKE3 store, applies it in a separate fresh clone, and runs the package tests in a separate sandbox. The verifier compares the staged tree and test evidence, using its own compiler cache. The operator also checks the protected test and signs the short-lived receipt. A prior evidence record never grants publication.
6. Publish to the disposable branch. Require a completed run, identical canonical messages after restart, replay of the original request with one decision and one pending start, the expected parent and tree, and green tests from a new clone. Look for PASS with base, tree and commit, and require exit code zero.

The printed witness directory contains result.json with the model, execution mode, tree, commit and elapsed milliseconds. It also contains private database state and keys. Never distribute the directory. The service started by final stays available until `bash scarlett.sh down`. The lab processes stop on exit.

## Negative control

The successful run also checks that changing the request body under the same ID returns HTTP 409 without another start. Run `bash scripts/verified-one.sh reject-receipt` for a wrong tree, `reject-stale` for a stale generation, `reject-unsigned` for a missing signature, `reject-expired` for an expired receipt, `reject-policy` for an unapproved policy, or `reject-authority` for a different signing key. Each run must reach publication, return a terminal error and leave the branch absent.

## Operator policy

Automated factory_publish requires successful, unfiltered run_cargo_test from the repository root, a positive test count and zero ignored or failed cases. Every new patch clears the previous result. A check-only build cannot authorize publication. A separate verifier controls an absolute directory named by SCARLETT_VERIFIED_RECEIPTS outside the checkout. Only that verifier should be able to write files there. Set SCARLETT_VERIFIED_TOOLCHAIN to the complete trimmed output of `SCARLETT_RUSTC -Vv`, using the same pinned compiler executable used by the verifier; receipt toolchain equality is exact. The file name is the staged Git tree ID followed by .json. Use the following schema, replacing all example values.

```json
{
  "policy": "scarlett-cargo-v1",
  "task_id": "<pending start ID>",
  "generation": 1,
  "worker_id": "<complete current lease token>",
  "artifact_id": "<lowercase BLAKE3 of exact patch bytes>",
  "repository": "<mapped URL>",
  "base": "<pinned commit>",
  "tree": "<verified tree>",
  "branch": "<approved destination>",
  "package": "approved_tool_fixture",
  "toolchain": "<complete trimmed rustc -Vv output>",
  "passed": 1,
  "failed": 0,
  "ignored": 0,
  "approved": true,
  "expires": 0
}
```

Use Unix seconds for expires, strictly in the future and at most one hour ahead. The fixture uses ten minutes. Use the current `claim_generation`, not the retry count. Write a detached Ed25519 signature over the exact JSON bytes to `<tree>.sig` before atomically installing `<tree>.json`. `SCARLETT_VERIFIER_PUBLIC_KEY` names the absolute file containing the raw 32-byte public key. Keep the signing key out of the worker and sandbox. Set `SCARLETT_ARTIFACT_STORE` to the shared artifact directory; use separate, trusted `SCARLETT_COMPILER_IMAGE_DIR` directories for verification and execution. Treat evidence and compiler caches as private to their respective trust domains.

Before the first verification on a new artifact store, pin the raw 32-byte public key of the service that signs verifier requests. Run this once as the operator who owns the store:

```bash
dev verify trust-caller \
  --store /absolute/path/to/artifacts \
  --public-key /absolute/path/to/caller.pub
```

Repeating the command with the same key succeeds. A store that is already pinned to another key refuses the change. Set `SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY` to the same file when running the verifier.

Interactive Git commit, push and PR actions have a separate human approval boundary. Reconcile audit-pending against Git before retrying. Retry an unresolved PR with the same session, branch, base and HEAD. If the first create failed before a remote PR existed, inspect the intent and remote manually before issuing a new operation.

## Runtime and review limits

- Each controller turn admits at most its configured rounds, including approved calls, and 131,072 estimated input tokens across requests. The estimate uses serialized bytes divided by three, rounded up. It resets for a new turn and is separate from provider usage. History reads take the latest 128 persisted rows and project up to 64 KiB beginning at an exchange boundary. Full transcripts remain available for replay.
- SCARLETT_DB_CONNECTIONS defaults to 4 and accepts 4–256. SCARLETT_RUN_SLOTS and SCARLETT_INTERACTIVE_SLOTS default to 8 and 2 and accept 1–256. Checkout admission leaves a pool slot free and caps concurrent leases at 32. Size all worker pools against the database limit and measure queue age and lease waits before scaling.
- /ready covers schema access and dispatcher availability. Check model inference and sandbox execution separately using final. Missing comparison refs now require fetching the base or explicitly selecting scope=uncommitted.
- CLI gates use GNU timeout with a 900-second deadline, a five-second kill grace and a bounded 4 KiB tail per stream. Missing scheduled gates block acceptance. The final iteration cannot write a repair without a later verification pass.
- The HTTP review runs local deterministic checks. Strict CLI review requires all model responses and distinct configured reviewer and builder model names. Model names are configuration claims. The CLI scope digest covers selected files. Neither the board nor this fixture certifies the whole product, external GitHub, formal refinement or fleet throughput.
- SCARLETT_ROUTER_LISTEN starts the built-in model router on a loopback address such as 127.0.0.1:11410; GET /status there shows its current model picks.
