# Verified Software Factory v3 — 20-Subagent Architecture & Audit Report

## Subagents 1–10 (Builder, Prover, Chaos & Gatekeeper Swarm)
1. **SpecArchitect** (Zone 1: `specs/`) — Formalizes requirements into typed Quint state machines (`lease_pool.qnt`, `control_plane.qnt`).
2. **VeilLeanProver** (Zone 1: `specs/`) — Runs `quint verify --backend veil` and Lean 4 kernel proofs (`--proofs`).
3. **BuilderCore** (Zone 2: `crates/engine/`) — Implements strict `#![no_std]`, `#![forbid(unsafe_code)]`, zero-allocation Rust state machines (`LeasePool`, `ControlPlaneEngine`).
4. **FluxRefiner** (Zone 2: `verify/flux-check/`) — Compile-time refinement type invariants (`#[flux_rs::sig(...)]`).
5. **KaniHarnessAgent** (Zone 2: `crates/engine/`) — Bounded MIR verification with `-Z concrete-playback --concrete-playback=print`.
6. **VerusProver** (Zone 2: `verify/verus-check/`) — Unbounded Rust-native SMT proofs (`requires`/`ensures`/`wf`).
7. **MutantHunter** (Zone 1: `crates/conformance/`) — Kills surviving `cargo-mutants` mutants by tightening `proptest` and `quint-connect` oracles.
8. **ShellBuilder** (Zone 2: `crates/shell/src/`) — Lock-free thread-per-core binary shard (`Rc<RefCell<...>>`, 24B/20B FNV-1a checksummed frames, connection caps, Slowloris timeouts).
9. **RedTeamChaos** (Zone 1: `crates/shell/tests/`) — 32-seed `turmoil` deterministic chaos (partitions, cross-tenant IDOR, stale-fence replays, truncated/corrupted frames, capacity saturation, host bounce recovery).
10. **GatekeeperAuditor** (Read-only) — Enforces Zone 1 immutability via `git status --porcelain`, symlink/path-traversal guards, and whitespace-normalized anti-cheat scanning.

## Subagents 11–20 (Independent Review & Validation Board)
11. **SpecFidelityReviewer** — Validates Quint-to-Rust action/guard alignment and `quint-connect` driver equivalence.
12. **ProofIntegrityAuditor** — Scans specs, proofs, and tests for `assume(false)`, `admit()`, `sorry`, `#[ignore]`, `todo!()`, and vacuous stubs.
13. **DeterminismPurityValidator** — Enforces `#![no_std]`, `#![forbid(unsafe_code)]`, and zero non-deterministic primitives in `crates/engine`.
14. **BareMetalPerfReviewer** — Audits lock-free shards (no `Mutex`/`RwLock`/`Arc`) and zero heap allocation on hot paths.
15. **SecurityRbacReviewer** — Audits cross-tenant RBAC checks, safe integer conversions (`u16::try_from`), and orchestrator path/symlink safety.
16. **ProtocolFuzzValidator** — Audits magic headers, FNV-1a checksums, reserved byte checks, connection limits, and I/O timeouts.
17. **MutationTestAuditor** — Audits `proptest` strategies, `u64::MAX` boundary coverage, and single-byte wire tamper fuzzing.
18. **ChaosCoverageReviewer** — Audits `turmoil` attack surface coverage and deterministic `REDTEAM_SEED` replayability.
19. **ToolchainBuildValidator** — Audits workspace Cargo isolation (`verify/flux-check`, `verify/verus-check`), feature-gated `quint-mbt`, and pure-Rust `PATH` lookup.
20. **ReleaseQuorumJudge** — Aggregates Reviewers 11–19, blocks on any Critical/High finding, signs the `ValidationCertificate` with a workspace FNV-1a digest, and routes `RemediationTicket`s back to Subagents 1–9.

## Fixes Verified in v3
* Resolved 3 Rust string-literal quote-escaping syntax errors in `crates/factory-cli/src/reviewers.rs` (lines 249, 431, and 456) using Rust raw string literals (`r#"..."#`).
* Verified backslash character literal escaping in `crates/factory-cli/src/swarm.rs` (`'\\'`).
* Verified `ProofIntegrityAuditor` skips self-scanning `swarm.rs`'s anti-cheat literal table while scanning all spec, core, conformance, and prover files.
* Passed string/comment-aware delimiter balance checks and Rust string-literal tokenization across all 24 files.
