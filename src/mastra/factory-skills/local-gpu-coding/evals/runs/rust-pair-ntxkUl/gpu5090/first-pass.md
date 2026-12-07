``` text

== SOURCE FORMAT ==
Diff in /home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090/src/lib.rs:171:
 
     Ok(result)
 }
+
FORMAT_EXIT=1 (observed preceding rustfmt check)

== COMPILE AND ACCEPTANCE ==
   Compiling selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090)
error[E0308]: mismatched types
  --> src/lib.rs:65:20
   |
43 | pub fn parse_selection(input: &str) -> Result<u64, ParseError> {
   |                                        ----------------------- expected `Result<u64, ParseError>` because of return type
...
65 |             return result;
   |                    ^^^^^^ expected `Result<u64, ParseError>`, found `Result<(), ParseError>`
   |
   = note: expected enum `Result<u64, _>`
              found enum `Result<(), _>`

For more information about this error, try `rustc --explain E0308`.
error: could not compile `selection_fixture` (lib) due to 1 previous error
TEST_EXIT=101

== STRICT SOURCE CLIPPY ==
    Checking selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090)
error[E0308]: mismatched types
  --> src/lib.rs:65:20
   |
43 | pub fn parse_selection(input: &str) -> Result<u64, ParseError> {
   |                                        ----------------------- expected `core::result::Result<u64, ParseError>` because of return type
...
65 |             return result;
   |                    ^^^^^^ expected `Result<u64, ParseError>`, found `Result<(), ParseError>`
   |
   = note: expected enum `core::result::Result<u64, _>`
              found enum `core::result::Result<(), _>`

For more information about this error, try `rustc --explain E0308`.
error: could not compile `selection_fixture` (lib) due to 1 previous error
CLIPPY_EXIT=101
```
