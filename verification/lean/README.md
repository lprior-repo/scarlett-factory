# Veil and Lean scheduler verification

Run from this directory with Lake installed:

```sh
lake build +ScarlettVerification.LeaseProtocol
```

This imports Veil directly from `https://github.com/verse-lab/veil.git` at
`d618dab314bf67d96f78e1ef226e9b2eb45f9080`; `lake-manifest.json` records the
transitive dependency revisions, and `lean-toolchain` pins Lean 4.36.0.

`ScarlettVerification/LeaseProtocol.lean` is a Veil 2 transition-system model,
not a replacement model checker. `#check_invariants` generates and checks
initializer/action preservation VCs for credit accounting, monotonic lease
fences, current independently verified matching-tree publication, exact
publication write counts, and credit return on failure. SMT trust is disabled
before VC generation. `#gen_theorems` registers successful VC theorems for the
Lean kernel; `#print axioms` records their dependencies. The module includes
satisfiable recovery/stale-completion and rejected-unverified-publication
traces, followed by an exhaustive Veil search over its finite state space.

The model deliberately bounds the domain to two tasks, two credits, and the
four generation values `g0`–`g3`; it does not prove unbounded generation,
arbitrary capacities, runtime/Rust/SQL refinement, concurrent execution,
provider verification, or an implementation's artifact writes. Rejection
actions are modeled as stuttering transitions; the write counter invariant
checks that only a successful publication increments writes. This is design
and protocol evidence, not an implementation proof.
