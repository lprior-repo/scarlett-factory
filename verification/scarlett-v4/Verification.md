# Scarlett v4 Derived Verification Snapshot

This normalized bundle contains captured historical verification evidence and specification artifacts. No checks were run as part of normalization; the results below reflect the original capture and are not verification of these transformed files. The external original archive preserves unmodified source evidence and provenance. Baseline commit: `42db5275b5b7662dad856f82d5b56b9e70ce7832`.

## Lifecycle model (`ScarlettFactory.tla`)

| Configuration | Specification | States generated | Distinct states | Depth | Result |
|---|---|---:|---:|---:|---|
| [ScarlettFactory.cfg](checks/lifecycle/ScarlettFactory.log) | Spec (+ `TypeOK`) | 8,086 | 4,336 | 56 | Pass |
| [Three.cfg](checks/lifecycle/Three.log) | ThreeSpec (+ `TypeOK`) | 306,890 | 94,781 | 91 | Pass |
| [Contention.cfg](checks/lifecycle/Contention.log) | ContentionSpec (+ `TypeOK`) | 800,554 | 253,525 | 106 | Pass |
| [Scheduler.cfg](checks/lifecycle/Scheduler.log) | GraphSpec (+ `GTypeOK`) | 401 | 202 | 11 | Pass |
| [Rollout.cfg](checks/lifecycle/Rollout.log) | LunaRolloutSpec (+ `LunaTypeOK`) | 210 | 192 | 17 | Pass |
| [Evidence.cfg](checks/lifecycle/Evidence.log) | EProtocol (+ `ETypeOK`) | 108 | 95 | 11 | Pass |
| [FourSimulate.cfg](FourSimulate.cfg) / [captured log](checks/lifecycle/Four-simulate.log) | FourSpec bounded simulation (+ `TypeOK`) | 2,044,958 | — | Historical capture: 4,000 sampled traces, up to 200 steps each; no distinct-state count or exhaustive result reported |

- The original capture records 6 exhaustive lifecycle configurations, 36 control cases, and action coverage. Those outcomes are historical, not newly verified on this normalized bundle.
- FourSimulate is bounded random simulation: its trace visits are samples, not an exhaustive state-space exploration. The supplied snapshot contains neither a command line for this run nor a Four.cfg exhaustive log/receipt; no exhaustive four-worker result is claimed.

## HTTP model (`ScarlettHTTP.tla` — 563 cleaned operations, 210 nodes, 177 families)

Each family is a separate finite model-checking run over that family's generated configuration; the totals below sum the per-family result records and do not represent a single global model run.

- **Contract mode:** **177 of 177** family runs pass, **14,206** distinct states summed across those runs ([results](checks/http/contract-results.txt)).
- **As-built mode:** **122 of 177** family runs pass; **55** family runs fail on recorded implementation gaps, **2,487** distinct states summed across those runs ([results](checks/http/asbuilt-results.txt)).
- **Historical fault-control logs:** The 13 supplied logs contain property failures but lack per-control TLC invocation configs; they remain incomplete historical observations, not verified mutation-test coverage ([logs](checks/http/controls/)). Run `TLA2TOOLS=/path/to/tla2tools.jar python3 http/run_controls.py /external/fresh-control-run` from the bundle root, then pass that fresh external path to `validate_v4.py <bundle_dir> <repo_dir> --http-control-evidence /external/fresh-control-run`. Fresh evidence binds distinct config, log and receipt files for every control; historical captures are never backfilled.

These finite models describe synthetic, bounded behavior; they do not execute the Rust implementation or establish runtime conformance.

## Normalization limits
- `validate_v4.py` requires the separately preserved original source archive at baseline `42db5275`; it was not run against transformed evidence. Current HTTP control evidence is provided explicitly through a fresh external evidence root; historical captures remain historical. Regenerate the complete bundle-relative `SHA256SUMS` after any final file changes.
- `openapi-spec-validator` was not run. No validation or TLC result was generated during this normalization.
