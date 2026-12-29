# Verifying Scarlett

Run commands from the repository root unless noted. Use a clean checkout, a non-root account and disposable data. Record the revision, tool versions and results. A passing model, a working UI and a published patch are different kinds of evidence.

## Release checks

Run `bash scripts/release-gate.sh` for the full [release gate](../scripts/release-gate.sh). For a focused check, supply one argument: `tools`, `crates`, `web-wasm`, `database`, `postgres-safety` or `board-browser`. The browser check requires Chromium and a matching ChromeDriver.

For an offline package, build with cached dependencies and `CARGO_NET_OFFLINE=true`. Use `tools/package` to stage the locked `dev` binary and complete Dioxus output from the same revision. Verify the manifest after relocation and run the package from a clean directory with its own configuration. Never include credentials, database files or checkout sources. Package checksums do not prove the service works.

## Local coding and publication

Start a local model serving `http://127.0.0.1:11001/v1/models`. Run `bash scripts/second-host-acceptance.sh publish`. The [script](../scripts/second-host-acceptance.sh) builds the server and review tools, uses disposable PostgreSQL and a loopback Git remote, and writes evidence under `verification/second-host/`. It checks that the parent fails, the published change passes, replay succeeds and a conflicting publication is refused. It does not test hosted GitLab or GitHub.

The script runs only `publish`. The [acceptance example](../crates/scarlett-server/examples/acceptance.rs) also supports `reject-receipt`, `reject-stale`, `reject-unsigned`, `reject-expired`, `reject-policy`, `reject-authority` and `reject-inference`. Run each required rejection case separately with the built server, acceptance example and `factory-cli` in the same absolute `CARGO_TARGET_DIR`, for example `bash scripts/verified-one.sh reject-stale`.

The [independent verifier](../deploy/systemd/scarlett-native-verifier.service) runs `dev verify serve` to check patches and sign receipts. It requires `verifier.env` and `policy.json` under `~/.config/scarlett/verifier/`. Service activation can generate the key pair but does not supply those files. Match the pinned toolchain and policy. Keep database and provider credentials out of the verifier environment. See [repository checks](../docs/repository-checkouts.md#approved-remote-publishing) for publication requirements.

## Workspace review

**Settings → Verification** runs a deterministic review of the [Verified Factory workspace](verified-factory/), not a review of a user's patch. It neither repairs code nor calls hosted models. The service installer does not package the review CLI. From a persistent checkout:

```sh
cargo install --locked --path verification/verified-factory/crates/factory-cli --root "$HOME/.local"
printf 'SCARLETT_VERIFICATION_CLI=%s\n' "$HOME/.local/bin/factory-cli"
printf 'SCARLETT_VERIFICATION_ROOT=%s\n' "$PWD/verification/verified-factory"
```

Add the two printed settings to the [service environment](../deploy/README.md), restart and check that `GET /web/verification` reports `enabled: true`. For `POST /web/verification/review`, HTTP 200 means the review completed. Check `certificate.approved` for the verdict. A busy board returns 409, missing configuration 503 and a CLI failure 502. The latest certificate is in memory until replacement or restart.

On a dedicated single-user database, `SCARLETT_LOCAL_OBSERVABILITY=1` records review spans, duration, logs and verdict scores. The local API includes unscoped records. `SCARLETT_PROVIDER_REGISTRY` names a read-only JSON file of public provider metadata; it does not authorize model calls.

## Focused checks

| Area | Command |
| --- | --- |
| Fleet policy simulation | `cargo run --locked -p scarlett-core --example fleet_trial -- --smoke` |
| Offline corpus replay | `cargo run --locked --offline --manifest-path verification/fuzz/smoke/Cargo.toml` |
| Lease and control-plane conformance | `cd verification/verified-factory && cargo test --locked -p conformance` (add `--features quint-mbt` with Quint installed) |
| Shell simulation | `cd verification/verified-factory && cargo test --locked -p shell --features sim` |
| Kani harness inventory | `cd verification/kani && cargo kani list --format json` |
| Fleet ledger model | `cd verification/tla && tlc -config Fleet400-smoke.cfg Fleet400.tla` |
| Lease protocol | `cd verification/lean && lake build +ScarlettVerification.LeaseProtocol` |

These checks have different bounds. A model result does not certify the runtime. In particular, `Fleet400-pause-witness.cfg` intentionally seeks a counterexample showing an existing reservation can promote while intake is paused.

## Archived v4 specification

The historical specification and audit briefs are stored in Git history, not maintained as current guides. From a full clone, reconstruct the bundle in a **new directory outside the repository**:

```sh
parent=$(mktemp -d)
bash verification/materialize-v4.sh "$parent/v4"
```

The [materializer](materialize-v4.sh) verifies the complete bundle against `SHA256SUMS` before publishing it. Open `ScarlettFactory.md` and `Verification.md` in the output. These describe the `42db5275` baseline, not current coverage. The A2A operations in that snapshot were subsequently removed.
