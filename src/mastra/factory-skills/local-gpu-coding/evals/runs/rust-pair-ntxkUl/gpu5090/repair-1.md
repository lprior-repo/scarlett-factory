``` text

== SOURCE FORMAT ==
FORMAT_EXIT=0

== COMPILE AND ACCEPTANCE ==
   Compiling selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.13s
     Running ../acceptance.rs (skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090/target/debug/deps/acceptance-e34a11349f2e6bfa)

running 21 tests
test an_empty_input_has_its_own_error ... ok
test decimal_leading_zeros_are_accepted_without_changing_selection ... ok
test bounds_checking_precedes_descending_range_detection ... ok
test full_width_range_includes_both_machine_word_boundaries ... ok
test every_ascii_non_digit_is_rejected_inside_a_numeric_token ... ok
test empty_comma_tokens_are_invalid_syntax ... ok
test leftmost_token_error_wins_without_global_grammar_rescanning ... ok
test maximum_byte_length_all_zero_number_is_still_valid ... ok
test maximum_byte_length_list_is_accepted_but_one_more_byte_is_rejected ... ok
test maximum_byte_length_nonzero_number_returns_range_error_without_panicking ... ok
test missing_or_extra_range_endpoints_are_invalid_syntax ... ok
test overlapping_ranges_and_duplicates_never_toggle_bits_off ... ok
test out_of_domain_endpoints_never_wrap_into_valid_bits ... ok
test oversized_input_takes_precedence_over_grammar_or_numeric_errors ... ok
test signs_whitespace_and_foreign_digits_are_rejected ... ok
test whole_token_grammar_errors_take_precedence_over_numeric_bounds ... ok
test single_values_select_the_exact_bit_for_every_valid_value ... ok
test descending_ranges_report_reversed_range_for_every_endpoint_pair ... ok
test all_singleton_pairs_form_a_union_independent_of_order_or_duplicates ... ok
test inclusive_ranges_match_a_membership_oracle_for_every_endpoint_pair ... ok
test generated_overlapping_ranges_match_a_set_union_oracle ... ok

test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

TEST_EXIT=0

== STRICT SOURCE CLIPPY ==
    Checking selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090)
error: item in documentation is missing backticks
  --> src/lib.rs:16:23
   |
16 | //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
   |                       ^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#doc_markdown
   = note: `-D clippy::doc-markdown` implied by `-D clippy::pedantic`
   = help: to override `-D clippy::pedantic` add `#[allow(clippy::doc_markdown)]`
help: try
   |
16 - //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
16 + //! Error precedence: `TooLong` → Empty → InvalidSyntax → OutOfRange → ReversedRange.
   |

error: item in documentation is missing backticks
  --> src/lib.rs:16:41
   |
16 | //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
   |                                         ^^^^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#doc_markdown
help: try
   |
16 - //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
16 + //! Error precedence: TooLong → Empty → `InvalidSyntax` → OutOfRange → ReversedRange.
   |

error: item in documentation is missing backticks
  --> src/lib.rs:16:57
   |
16 | //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
   |                                                         ^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#doc_markdown
help: try
   |
16 - //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
16 + //! Error precedence: TooLong → Empty → InvalidSyntax → `OutOfRange` → ReversedRange.
   |

error: item in documentation is missing backticks
  --> src/lib.rs:16:70
   |
16 | //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
   |                                                                      ^^^^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#doc_markdown
help: try
   |
16 - //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
16 + //! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → `ReversedRange`.
   |

error: docs for function returning `Result` missing `# Errors` section
  --> src/lib.rs:43:1
   |
43 | pub fn parse_selection(input: &str) -> Result<u64, ParseError> {
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#missing_errors_doc
   = note: `-D clippy::missing-errors-doc` implied by `-D clippy::pedantic`
   = help: to override `-D clippy::pedantic` add `#[allow(clippy::missing_errors_doc)]`

error: needless call to `as_bytes`
  --> src/lib.rs:44:8
   |
44 |     if input.as_bytes().len() > 256 {
   |        ^^^^^^^^^^^^^^^^^^^^^^ help: `len()` can be called directly on strings: `input.len()`
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#needless_as_bytes
   = note: `-D clippy::needless-as-bytes` implied by `-D warnings`
   = help: to override `-D warnings` add `#[allow(clippy::needless_as_bytes)]`

error: this loop could be written as a `for` loop
  --> src/lib.rs:55:5
   |
55 |     while let Some(token) = tokens.next() {
   |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ help: try: `for token in tokens`
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#while_let_on_iterator
   = note: `-D clippy::while-let-on-iterator` implied by `-D warnings`
   = help: to override `-D warnings` add `#[allow(clippy::while_let_on_iterator)]`

error: this block may be rewritten with the `?` operator
  --> src/lib.rs:60:9
   |
60 | /         if let Err(e) = parse_token(token, &mut mask) {
61 | |             return Err(e);
62 | |         }
   | |_________^ help: replace it with: `parse_token(token, &mut mask)?;`
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#question_mark
   = note: `-D clippy::question-mark` implied by `-D warnings`
   = help: to override `-D warnings` add `#[allow(clippy::question_mark)]`

error: indexing into a string may panic if the index is within a UTF-8 character
  --> src/lib.rs:88:22
   |
88 |         let start = &token[..hyphen_idx];
   |                      ^^^^^^^^^^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#string_slice
   = note: requested on the command line with `-D clippy::string-slice`

error: indexing into a string may panic if the index is within a UTF-8 character
  --> src/lib.rs:89:20
   |
89 |         let end = &token[hyphen_idx + 1..];
   |                    ^^^^^^^^^^^^^^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#string_slice

error: arithmetic operation that can potentially result in unexpected side-effects
  --> src/lib.rs:89:26
   |
89 |         let end = &token[hyphen_idx + 1..];
   |                          ^^^^^^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#arithmetic_side_effects
   = note: requested on the command line with `-D clippy::arithmetic-side-effects`

error: casting `u64` to `u8` may truncate the value
   --> src/lib.rs:105:21
    |
105 |         let start = start as u8;
    |                     ^^^^^^^^^^^
    |
    = help: if this is intentional allow the lint with `#[allow(clippy::cast_possible_truncation)]` ...
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#cast_possible_truncation
    = note: `-D clippy::cast-possible-truncation` implied by `-D clippy::pedantic`
    = help: to override `-D clippy::pedantic` add `#[allow(clippy::cast_possible_truncation)]`
help: ... or use `try_from` and handle the error accordingly
    |
105 -         let start = start as u8;
105 +         let start = u8::try_from(start);
    |

error: using a potentially dangerous silent `as` conversion
   --> src/lib.rs:105:21
    |
105 |         let start = start as u8;
    |                     ^^^^^^^^^^^
    |
    = help: consider using a safe wrapper for this conversion
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#as_conversions
    = note: requested on the command line with `-D clippy::as-conversions`

error: casting `u64` to `u8` may truncate the value
   --> src/lib.rs:106:19
    |
106 |         let end = end as u8;
    |                   ^^^^^^^^^
    |
    = help: if this is intentional allow the lint with `#[allow(clippy::cast_possible_truncation)]` ...
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#cast_possible_truncation
help: ... or use `try_from` and handle the error accordingly
    |
106 -         let end = end as u8;
106 +         let end = u8::try_from(end);
    |

error: using a potentially dangerous silent `as` conversion
   --> src/lib.rs:106:19
    |
106 |         let end = end as u8;
    |                   ^^^^^^^^^
    |
    = help: consider using a safe wrapper for this conversion
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#as_conversions

error: manual implementation of an assign operation
   --> src/lib.rs:109:13
    |
109 |             *mask = *mask | bit;
    |             ^^^^^^^^^^^^^^^^^^^ help: replace it with: `*mask |= bit`
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#assign_op_pattern
    = note: `-D clippy::assign-op-pattern` implied by `-D warnings`
    = help: to override `-D warnings` add `#[allow(clippy::assign_op_pattern)]`

error: manual implementation of an assign operation
   --> src/lib.rs:120:9
    |
120 |         *mask = *mask | bit;
    |         ^^^^^^^^^^^^^^^^^^^ help: replace it with: `*mask |= bit`
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#assign_op_pattern

error: item in documentation is missing backticks
   --> src/lib.rs:127:18
    |
127 | /// returning an OutOfRange error if the value would not fit
    |                  ^^^^^^^^^^
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#doc_markdown
help: try
    |
127 - /// returning an OutOfRange error if the value would not fit
127 + /// returning an `OutOfRange` error if the value would not fit
    |

error: casts from `u8` to `u64` can be expressed infallibly using `From`
   --> src/lib.rs:137:21
    |
137 |         let digit = b.wrapping_sub(b'0') as u64;
    |                     ^^^^^^^^^^^^^^^^^^^^^^^^^^^
    |
    = help: an `as` cast can become silently lossy if the types change in the future
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#cast_lossless
    = note: `-D clippy::cast-lossless` implied by `-D clippy::pedantic`
    = help: to override `-D clippy::pedantic` add `#[allow(clippy::cast_lossless)]`
help: use `u64::from` instead
    |
137 -         let digit = b.wrapping_sub(b'0') as u64;
137 +         let digit = u64::from(b.wrapping_sub(b'0'));
    |

error: using a potentially dangerous silent `as` conversion
   --> src/lib.rs:137:21
    |
137 |         let digit = b.wrapping_sub(b'0') as u64;
    |                     ^^^^^^^^^^^^^^^^^^^^^^^^^^^
    |
    = help: consider using a safe wrapper for this conversion
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#as_conversions

error: manual implementation of an assign operation
   --> src/lib.rs:145:9
    |
145 |         result = result * 10;
    |         ^^^^^^^^^^^^^^^^^^^^ help: replace it with: `result *= 10`
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#assign_op_pattern

error: arithmetic operation that can potentially result in unexpected side-effects
   --> src/lib.rs:145:18
    |
145 |         result = result * 10;
    |                  ^^^^^^^^^^^
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#arithmetic_side_effects

error: arithmetic operation that can potentially result in unexpected side-effects
   --> src/lib.rs:147:21
    |
147 |         if result > u64::MAX - digit {
    |                     ^^^^^^^^^^^^^^^^
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#arithmetic_side_effects

error: manual implementation of an assign operation
   --> src/lib.rs:150:9
    |
150 |         result = result + digit;
    |         ^^^^^^^^^^^^^^^^^^^^^^^ help: replace it with: `result += digit`
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#assign_op_pattern

error: arithmetic operation that can potentially result in unexpected side-effects
   --> src/lib.rs:150:18
    |
150 |         result = result + digit;
    |                  ^^^^^^^^^^^^^^
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#arithmetic_side_effects

error: could not compile `selection_fixture` (lib) due to 25 previous errors
CLIPPY_EXIT=101
```
