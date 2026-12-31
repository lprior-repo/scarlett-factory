# Approval predicate — shared Rust macro and Verus proof

The GitLab group review lane publishes one note per merge request, and its header
says either `approved` or `changes requested`. That decision is defined once, in
[`approval.rs`](approval.rs), as a single expression macro:

```rust
macro_rules! review_approved {
    ($findings:expr, $binaries:expr) => {
        $findings == 0 && $binaries == 0
    };
}
```

Two consumers include that file verbatim:

- `crates/scarlett-server/src/gitlab_group_review/notes.rs` — `include!` brings the
  macro into the module, and `body` uses it for the verdict header and for the
  "no concrete correctness regressions identified" trailer.
- [`approval_proof.rs`](approval_proof.rs) — `include!` brings the same macro into
  the Verus crate, so the proof reasons about the expression the service
  evaluates rather than a copy that could drift.

There is no second definition of the predicate anywhere.

## Claim proven

A note is approved **iff** the reviewed diff produced zero candidate defects and
zero binary changes — equivalently, the `approved` label appears exactly when
nothing is outstanding.

## Results

`verus approval_proof.rs` (Verus 0.2026.05.05.d03e906):

```
verification results:: 7 verified, 0 errors
```

`cargo test -p scarlett-server --bin dev gitlab_group_review::notes`:

```
test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 2416 filtered out; finished in 0.01s
```

including `approved_body_round_trips`, `changes_requested_body_round_trips` and
`binary_changes_request_changes_without_findings`, which exercise the shared
macro through `notes::body`.

Seven verified items, no `assume`, `admit`, `external_body` or `axiom` anywhere in
this directory — every obligation is closed by the definition of the shared macro:

| item | obligation |
| --- | --- |
| `decide` (exec) | compiled decision equals spec `approved` |
| `approved_iff_clean` | approval `<==>` findings == 0 && binaries == 0 |
| `finding_blocks_approval` | findings > 0 implies not approved |
| `binary_blocks_approval` | binaries > 0 implies not approved |
| `approved_means_clean` | approved implies both counts are zero |
| `approved_label_iff_clean` | `"approved"` label `<==>` both counts zero |
| `label_matches_decision` | header label agrees with the decision |

## Reproduce

```sh
cd verification/verus/gitlab-review && verus approval_proof.rs
cargo test -p scarlett-server gitlab_group_review::notes
```
