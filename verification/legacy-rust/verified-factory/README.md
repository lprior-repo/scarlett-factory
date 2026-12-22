# Verified Software Factory v3 (20-Subagent Architecture)

A pure-Rust prototype AI software factory combining:
* **Subagents 1–10 (Builder, Prover & Chaos Swarm):** Quint/Veil/Lean 4, Flux, `proptest`, `quint-connect`, `cargo-mutants`, Kani concrete playback, Verus, bare-metal shard shell, `turmoil` deterministic chaos, and `GatekeeperAuditor`.
* **Subagents 11–20 (Independent Review & Validation Board):** 9 specialist dual-layer validators (deterministic static auditors + optional cross-model LLM reviewers) governed by Subagent 20 (`ReleaseQuorumJudge`).

## Workspace Layout

```text
verified-factory-v3/
├── Cargo.toml                            # Stable-safe workspace (excludes Flux/Verus crates)
├── specs/
│   ├── lease_pool.qnt                    # Zone 1: Locked Quint spec for LeasePool
│   └── control_plane.qnt                 # Zone 1: Locked Quint spec for ControlPlaneEngine (incl. fence check)
├── verify/
│   ├── flux-check/                       # Isolated Flux refinement crate (`cargo flux --manifest-path ...`)
│   └── verus-check/                      # Isolated Verus SMT proof crate (`cargo verus --manifest-path ...`)
└── crates/
    ├── engine/                           # Zone 2: Zero-dep, #![no_std], #![forbid(unsafe_code)] core
    │   └── src/
    │       ├── lib.rs                    # LeasePool<N> + Kani harnesses (LeasePool & ControlPlane)
    │       └── domain.rs                 # VerifiedStateMachine trait + ControlPlaneEngine<SLOTS>
    ├── conformance/                      # Zone 1: Locked oracles (proptest + feature-gated quint-connect)
    │   └── tests/
    │       ├── prop_state_machine.rs     # Shrunk fuzzers + boundary tests + wire round-trip fuzzing
    │       ├── mbt_quint.rs              # quint-connect driver for LeasePool (`--features quint-mbt`)
    │       └── mbt_control_plane.rs      # quint-connect driver for ControlPlane (`--features quint-mbt`)
    ├── shell/                            # Zone 2/1: Lock-free shard + checksummed 24B/20B framing + chaos
    │   ├── src/lib.rs                    # FNV-1a checksummed framing, connection cap, Slowloris timeouts
    │   └── tests/redteam_turmoil.rs      # 32-seed partitions, IDOR, stale-fence, truncation, capacity, bounce
    └── factory-cli/                      # 20-subagent async orchestrator
        └── src/
            ├── main.rs                   # Stage 0 / A / B / C (Review Board) + guarded repair loop
            ├── swarm.rs                  # Subagents 1–10, hardened path/symlink/anti-cheat guardrails
            └── reviewers.rs              # Subagents 11–20: deterministic validators + cross-model quorum
```

## Running in Scarlett

Scarlett uses the engine’s lease pool to serialize reviews. The native server
runs the review board in a separate process with an empty environment and
a fixed working directory. Open **Settings → Verification** in a factory
to inspect the latest result. The panel reviews this workspace, including
the engine, specs, shell, conformance tests and verification tools. Its
workspace digest identifies the inputs and is not a digital signature.

The web action does not run the repair loop or invoke hosted models. Use
the CLI for the full pipeline. The default CLI reports unavailable optional
tools as skipped. Use `--strict` to require the external verification tools.
See [Quint checks](QUINT.md) for model-based replay and bounded simulation.

## Quick Start

```bash
# 1. Run from the nested workspace in the Scarlett checkout.
cd rust/verified-factory

# 2. Run property & boundary tests (works on stable Rust with zero external provers)
cargo test -p conformance

# 3. Run quint-connect trace conformance for BOTH specs (requires `quint` on PATH)
cargo test -p conformance --features quint-mbt -- --nocapture

# 4. Run the Red-Team turmoil chaos suite (32 deterministic seeds across 6 attack classes)
cargo test -p shell --features sim -- --nocapture

# 5. Run the standalone 10-subagent Review & Validation Board (Subagents 11–20)
cargo run -p factory-cli -- --review-only

# 6. Run the full 20-subagent pipeline (Builder/Prover gates + Review Board quorum)
cargo run -p factory-cli

# 7. Enable cross-model LLM automation (separate builder & reviewer models recommended)
export FACTORY_LLM_URL="https://api.openai.com/v1/chat/completions"
export FACTORY_LLM_KEY="sk-builder-..."
export FACTORY_LLM_MODEL="gpt-4.1"
export FACTORY_REVIEWER_URL="https://api.openai.com/v1/chat/completions"
export FACTORY_REVIEWER_KEY="sk-reviewer-..."
export FACTORY_REVIEWER_MODEL="o3"
cargo run -p factory-cli -- --max-iters 5 --unanimous
```
