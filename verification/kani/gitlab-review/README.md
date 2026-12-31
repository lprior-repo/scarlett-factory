# GitLab review fragment bounds: Kani

Standalone Cargo package for the fragment arithmetic that
`crates/scarlett-server/src/gitlab_group_review/diff.rs` uses when cutting a
GitLab `raw_diffs` patch into `BATCH_LIMIT`-sized pieces. The production code
lives in `crates/scarlett-server/src/gitlab_group_review/fragment.rs` and is
included by path from `src/lib.rs`, so no arithmetic is copied. This package is
outside the root Cargo workspace.

## Harnesses

- `proofs::fragment_len_never_exceeds_the_batch_limit_or_the_patch`: over
  arbitrary patch lengths, UTF-8 boundaries and newline offsets consistent with
  them, asserts the cut never exceeds `BATCH_LIMIT`, the patch, or the boundary.
- `proofs::fragment_len_is_the_boundary_without_a_newline`: with no newline in
  the second half, the cut is exactly `rest_len.min(BATCH_LIMIT)`.
- `proofs::fragment_len_newline_cut_keeps_the_second_half`: a newline in the
  second half moves the cut to just after it, above the half point and no
  further than the boundary.
- `proofs::fragment_len_budget_edges`: exact values for a patch of 1 byte, one
  exactly at the budget, one past it, and newlines at both ends of the search.
- `proofs::next_fragment_short_patch_is_the_whole_patch`: a real short patch is
  returned unchanged.
- `proofs::next_fragment_short_symbolic_patch_is_never_cut`: a symbolic prefix
  (0-4 characters) of a static mixed 1-4 byte UTF-8 string is returned
  unchanged, since it is below the budget. It uses safe slicing by character
  count with `#[kani::unwind(5)]` and no `unsafe`; symbolic `String` and
  symbolic-byte `from_utf8` constructions were removed because they
  exhausted resources.

## Ordinary test

- `tests::next_fragment_short_mixed_width_patch_is_whole_patch`: a concrete
  repeated sequence of 1-4 byte UTF-8 characters is returned unchanged.
- `tests::next_fragment_cuts_long_multibyte_patch_after_newline`: a concrete
  patch longer than the budget, of three- and four-byte characters, is cut
  just after its newline on a character boundary. This is an ordinary Rust
  test, not a Kani proof: as a harness it needed a giant unwind and ran out
  of resources, so it is executed with `cargo test` instead. Run it with:

```sh
cargo test --manifest-path verification/kani/gitlab-review/Cargo.toml
```

Run one Kani harness at a time from the repository root (all six listed
above):

```sh
cargo kani --manifest-path verification/kani/gitlab-review/Cargo.toml -j 1 \
  --harness "proofs::fragment_len_never_exceeds_the_batch_limit_or_the_patch"
```
