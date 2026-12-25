# Vendored code

Copied from other projects and built as part of Scarlett's workspace. Files keep
their upstream layout, and `rustfmt.toml` turns formatting off here, so a later
upstream version is easy to diff.

| Folder | Source | Commit | License |
|---|---|---|---|
| `petri/ir`, `petri/engine`, `petri/frontend` | `lithoscomputer/petri`, `crates/core` | `6953f64718626bade77fe01238e3af5fce58494e` | `petri/LICENSE-MIT` or `petri/LICENSE-APACHE` |
| `petri/store`, `petri/executor`, `petri/steps`, `petri/driver`, `petri/runtime`, `petri/execution`, `petri/testkit` | `lithoscomputer/petri`, `crates/core` | same | same |
| `petri/attractor` | `lithoscomputer/petri`, `crates/attractor/frontend` | same | same |
| `petri/attractor-steps` | `lithoscomputer/petri`, `crates/attractor/steps` | same | same |
| `petri/fabro` | `lithoscomputer/petri`, `crates/fabro/frontend` and `crates/fabro/oracle` | same | same |
| `petri/lean`, `petri/engine-spec.md` | `lithoscomputer/petri` | same | same |
| `fabro/redact` | `fabro-sh/fabro`, `lib/foundation/fabro-redact` | `f4df4ee328ed9b094a94a4b41c079d5d214c7b98` | `fabro/LICENSE.md` |
| `fabro/checkpoint` | `fabro-sh/fabro`, `lib/components/fabro-checkpoint` | same | `fabro/LICENSE.md` |
| `fabro/redact/data/gitleaks.toml` | `gitleaks/gitleaks`, through Fabro | same | `fabro/LICENSE-gitleaks` |

## Changes from upstream

- Each `Cargo.toml` names its own dependency versions and forbids unsafe code.
- `toml` moved from 0.9 to 1 and `shlex` from 1 to 2, to share versions with Scarlett.
- `petri/engine/src/apply.rs` allows one long argument list, as upstream's lint settings do.
- `petri/ir/src/graph.rs` and `petri/attractor/src/template.rs` read numbers in a
  way that works with serde_json's `arbitrary_precision`, which Scarlett turns on.
  Without this, a saved workflow fails to load.
- `petri/engine/tests/lean_model.rs` looks for the model in `petri/lean`.
- Petri's sandbox layer is not copied. `petri/runtime/src/no_environment.rs` is
  Scarlett's and takes its place: it runs no process and holds no files. The
  sandbox code in `runtime.rs`, `resource.rs`, `coordinator` and `prune.rs` went
  with it.
- `petri/attractor-steps` keeps the steps that need no model, shell or sandbox.
  It drops the hooks around forks. Scarlett's own steps are in `scarlett-workflow`.
- `petri/attractor-steps/tests/support` is Scarlett's. It runs the copied parallel
  and step tests on real `bash`, in tests only.
- `petri/fabro/oracle` holds results recorded from the real Fabro program. The
  harness that records them is not copied.
- `petri/testkit` keeps the simulator, the store contract and the run folder.
- Upstream tests that start real processes or sandboxes are not copied.
- `fabro/redact` keeps `redact_string` only. Its JSON, URL and stream helpers are dropped.
- `fabro/checkpoint` keeps `trailer.rs` only. The rest signed commits as Fabro.

## Checking the engine against its proofs

The `lean_model` test skips itself unless the Lean model is built. With Lean
4.34.1 installed:

    (cd vendor/petri/lean && lake build)
    PETRI_REQUIRE_LEAN_MODEL=1 cargo test -p petri-engine --test lean_model
