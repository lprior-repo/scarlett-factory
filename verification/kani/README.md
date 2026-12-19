# Scarlett production guards: Kani

This standalone Cargo package includes `crates/scarlett-core/src/guards.rs` by
path, so every predicate under check is the production implementation. It is
kept outside both the root and `rust/verified-factory` Cargo workspaces.

## Run

From the repository root, with the repository's pinned Rust toolchain and
Kani installed:

```sh
systemd-run --user --scope --collect \
  -p MemoryHigh=20G -p MemoryMax=24G -p MemorySwapMax=0 \
  cargo kani --manifest-path "$PWD/verification/kani/Cargo.toml" -j 1

cd "$PWD/verification/kani" && systemd-run --user --scope --collect \
  -p MemoryHigh=20G -p MemoryMax=24G -p MemorySwapMax=0 \
  cargo kani list --format json

systemd-run --user --scope --collect \
  -p MemoryHigh=20G -p MemoryMax=24G -p MemorySwapMax=0 \
  cargo kani --manifest-path "$PWD/rust/verified-factory/Cargo.toml" \
  --package engine -j 1
```

## Evidence

- `cargo kani --manifest-path /home/lewis/src/Scarlett/verification/kani/Cargo.toml -j 1 --output-format=regular`, under `systemd-run --user --scope --collect -p MemoryHigh=20G -p MemoryMax=24G -p MemorySwapMax=0`: exit 0; Kani 0.68.0, CBMC 6.11.0; five harnesses passed, all 17/17 cover points satisfied, `VERIFICATION:- SUCCESSFUL`.
- `cargo kani list --format json`, run from `verification/kani`: exit 0; JSON inventory reports exactly these five proof harnesses and zero contract harnesses. The generated inventory is intentionally not checked in.
- `cargo kani --manifest-path /home/lewis/src/Scarlett/rust/verified-factory/Cargo.toml --package engine -j 1 --output-format=regular`, under the same systemd scope and memory cap: exit 0; the existing two engine harnesses passed, 0/191 properties failed, `VERIFICATION:- SUCCESSFUL`. Existing engine harness source was left intact. Kani warned that the engine crate contains unsupported constructs (`caller_location` and `foreign function`); because both selected harnesses verified successfully, those constructs were not reachable from the checked paths. Kani list for the existing whole workspace was not retained; it triggers extra package compilation and wrote a transient `kani-list.json`, which was removed after inspection.
- Rust toolchain: `rustc 1.97.1`, pinned by repository `rust-toolchain.toml`; cargo 1.97.1. Kani reported `CBMC 6.11.0`; solver output identifies CaDiCaL 3.0.0. No custom solver/backend flags or disabled-check flags were used.
- Both verification runs used `-j 1`, `MemoryHigh=20G`, `MemoryMax=24G`, `MemorySwapMax=0`; no custom unwind bound was needed (no loops or recursive code in the new harnesses).

## Harnesses and limits

- `proofs::credit_guard_enforces_all_boundaries`: exact-credit acceptance, zero-cost rejection, unmet dependency-counter rejection, exhausted-credit rejection, and insufficient-credit rejection over arbitrary `u32` inputs.
- `proofs::generation_increment_rolls_over_without_wrapping`: checks production checked increment for every `u64`, including first generation and exhaustion.
- `proofs::stale_generation_is_rejected`: checks that zero and stale fences cannot pass the production current-fence check or publish guard; the matching-positive and rejected domains are covered.
- `proofs::publication_requires_current_verified_matching_artifact`: checks each conjunct of the production publication predicate and its positive case; verification failure and tree mismatch are reachable rejected cases.
- `proofs::recovery_refunds_credit_and_fences_the_old_attempt`: a bounded two-attempt consumer trace exercising production eligibility and generation guards; models one reserved credit being refunded on failure/expiry, then checks the old fence cannot publish and a verified recovery result can. Credit bookkeeping is the harness's explicit one-credit transition model, not a claim that the pure guard module implements runtime recovery or concurrency.

The recovery trace assumes only that two generation increments fit; covers establish the initial and last admissible generation values are reachable. The credit harness also covers a dependency-ready task with zero available credits, demonstrating the exhausted-credit rejection case; the other harnesses use no assumptions. No stubs, contracts, unsafe blocks, or experimental Kani APIs are used. These are bounded checks of production pure guards and one small modeled recovery trace, not end-to-end, concurrency, or unbounded workflow proofs.
