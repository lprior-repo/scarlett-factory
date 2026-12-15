# AGENTS.md

## CRITICAL: Load `mastra` skill first

Load the `mastra` skill BEFORE any Mastra work. Never rely on cached knowledge — APIs change between versions.

## Two implementations

- **Node Factory** remains the production reference. `src/mastra/index.ts` wires the shipped Factory for verification with `npm run dev`. The repository no longer ships the Node service unit. `vendor/*.tgz` are packed from the `factory-local-single-user` fork branch. Do not hand-edit installed packages.
- **Rust port** lives in `rust/`. Each crate is its own package, so drive cargo with `--manifest-path rust/<crate>/Cargo.toml`. The toolchain is pinned by `rust-toolchain.toml` (1.97.1). `rust/app` (binary `dev`) is a native-only loopback candidate. It requires `DATABASE_URL` and `FACTORY_CREDENTIAL_ENCRYPTION_KEY`. The opt-in unit is `deploy/systemd/scarlett-native.service`. Unported routes can return `501 native_route_unavailable`. Use `rust-anything app lift . --json` to measure cutover.

## Ledgers

- `rust/MAP.md` — port evidence ledger: what each crate covers and what is explicitly not ported. Update it when a slice lands. It records evidence, not current code; when it and a gate report disagree, the report wins.
- `rust/MASTRA-INVENTORY.md` — capability inventory and slice acceptance oracles (slices 1–17).
- `rust/parity/README.md` — record/replay and cutover procedure.
- `rust/parity/rust-anything-gate-status.md` — last measured Rust Anything gate evidence.
- `rust/web/PARITY-GAPS.md`, `rust/parity/web-route-native-gaps.md`, `rust/parity/ui-native-only-gaps.md` — route and browser gaps.
- `docs/superpowers/specs/2026-12-13-scarlett-factory-design.md` — Scarlett outcome layer design: loops, metrics, controls and the Rust standard for what a good outcome is.
- `docs/superpowers/plans/2026-12-13-scarlett-rust-00-roadmap.md` — outcome layer roadmap and status (plans A1 to A7, Track B program removals). It wins over the design where they disagree.

## Rules

- Register all agents, tools, workflows, and scorers in `src/mastra/index.ts`.
- Use the `dev` and `build` scripts from `package.json` instead of running `mastra dev` / `mastra build` directly.
- Do not add code comments.
- A registered route is not a port. Any `original::proxy` / `Original::Disabled` branch left on a request path is a gap; record it, never claim the surface as native.
- Every port needs a replay against captured original output (fixture in that crate's `tests/fixtures/`), or a written reason capture is impossible. Capture drivers stay throwaway in `$TMPDIR` unless a committed driver already exists.
- Put scratch labs, capture output, and `CARGO_TARGET_DIR` under `$TMPDIR` (disk-backed), or run heavy jobs through `target-reaper-scratch run`; never hardcode `/tmp`. Here `/tmp` is RAM-backed tmpfs that can only spill to swap, and filling it gets running apps killed by systemd-oomd.
- The migration target is Node-free Rust. Do not add JavaScript, TypeScript, or Python sources; `bash rust/parity/check-source-languages.sh` is the policy check, and its current offenders (vendored C headers, root capture scripts) are not precedent. Never edit `node_modules/`, `vendor/*.tgz`, or vendored crates (`rust/mastra-settings/vendor/`) to make a gate pass.
- Front-door routes live in `rust/parity/factory-router.rs` and `rust/parity/factory-board-routes.rs`; add recorded cases with them.
- Gate a touched crate with `cargo test --locked --manifest-path …`, `cargo clippy --locked --all-targets --manifest-path … -- -D warnings`, and `cargo fmt --manifest-path … --check`.
- Front-door changes also run their `rust/parity/run-*.sh` replay. `rust/parity/run-all-replays.sh` needs the disposable lab and is the join gate, not the inner loop.
- Cutover requires `rust-anything obligations . --check` and `rust-anything app lift . --json` to pass with no waivers. Do not add waivers to make them pass.

## Cutover definition of done

The release build runs with no Node, npm, or vendored JavaScript available, and:

- boots and restarts against a copy of existing Factory data;
- completes one intake-to-completion lifecycle with a real provider and sandbox;
- serves live browser updates and both Velvet worker service loops;
- has native deployment entry points, health/readiness, and graceful shutdown.

Still open on that path: runtime composition (dispatcher loop, run lifecycle, live turn and stream, feed broker backend, sandbox lifecycle, Postgres adapters), auth and provider/credential routes, the remaining integration route families and proxy branches, the unbuilt browser pages, and the evidence runs above.

## Resources

- [Mastra Documentation](https://mastra.ai/llms.txt)
