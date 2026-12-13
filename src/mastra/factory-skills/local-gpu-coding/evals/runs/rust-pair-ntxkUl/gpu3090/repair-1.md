``` text

== SOURCE FORMAT ==
FORMAT_EXIT=0

== COMPILE AND ACCEPTANCE ==
   Compiling selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu3090)
error[E0308]: mismatched types
    --> src/lib.rs:62:46
     |
  62 |             let bit = match 1u64.checked_shl(value) {
     |                                  ----------- ^^^^^ expected `u32`, found `u8`
     |                                  |
     |                                  arguments to this method are incorrect
     |
note: method defined here
    --> /home/lewis/.rustup/toolchains/nightly-2026-04-27-x86_64-unknown-linux-gnu/lib/rustlib/src/rust/library/core/src/num/uint_macros.rs:1989:22
     |
1989 |           pub const fn checked_shl(self, rhs: u32) -> Option<Self> {
     |                        ^^^^^^^^^^^
     |
    ::: /home/lewis/.rustup/toolchains/nightly-2026-04-27-x86_64-unknown-linux-gnu/lib/rustlib/src/rust/library/core/src/num/mod.rs:1275:5
     |
1275 | /     uint_impl! {
1276 | |         Self = u64,
1277 | |         ActualT = u64,
1278 | |         SignedT = i64,
...    |
1298 | |         bound_condition = "",
1299 | |     }
     | |_____- in this macro invocation
     = note: this error originates in the macro `uint_impl` (in Nightly builds, run with -Z macro-backtrace for more info)
help: you can convert a `u8` to a `u32`
     |
  62 |             let bit = match 1u64.checked_shl(value.into()) {
     |                                                   +++++++

error[E0308]: mismatched types
    --> src/lib.rs:79:48
     |
  79 |                 let b = match 1u64.checked_shl(bit) {
     |                                    ----------- ^^^ expected `u32`, found `u8`
     |                                    |
     |                                    arguments to this method are incorrect
     |
note: method defined here
    --> /home/lewis/.rustup/toolchains/nightly-2026-04-27-x86_64-unknown-linux-gnu/lib/rustlib/src/rust/library/core/src/num/uint_macros.rs:1989:22
     |
1989 |           pub const fn checked_shl(self, rhs: u32) -> Option<Self> {
     |                        ^^^^^^^^^^^
     |
    ::: /home/lewis/.rustup/toolchains/nightly-2026-04-27-x86_64-unknown-linux-gnu/lib/rustlib/src/rust/library/core/src/num/mod.rs:1275:5
     |
1275 | /     uint_impl! {
1276 | |         Self = u64,
1277 | |         ActualT = u64,
1278 | |         SignedT = i64,
...    |
1298 | |         bound_condition = "",
1299 | |     }
     | |_____- in this macro invocation
     = note: this error originates in the macro `uint_impl` (in Nightly builds, run with -Z macro-backtrace for more info)
help: you can convert a `u8` to a `u32`
     |
  79 |                 let b = match 1u64.checked_shl(bit.into()) {
     |                                                   +++++++

For more information about this error, try `rustc --explain E0308`.
error: could not compile `selection_fixture` (lib) due to 2 previous errors
TEST_EXIT=101
CLIPPY_BLOCKED=compilation_or_behavior_failure
```
