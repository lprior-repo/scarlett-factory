``` text

== SOURCE FORMAT ==
FORMAT_EXIT=0

== COMPILE AND ACCEPTANCE ==
   Compiling selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.10s
     Running ../acceptance.rs (skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090/target/debug/deps/acceptance-e34a11349f2e6bfa)

running 21 tests
test an_empty_input_has_its_own_error ... ok
test bounds_checking_precedes_descending_range_detection ... ok
test decimal_leading_zeros_are_accepted_without_changing_selection ... ok
test empty_comma_tokens_are_invalid_syntax ... ok
test every_ascii_non_digit_is_rejected_inside_a_numeric_token ... ok
test full_width_range_includes_both_machine_word_boundaries ... ok
test leftmost_token_error_wins_without_global_grammar_rescanning ... ok
test maximum_byte_length_all_zero_number_is_still_valid ... ok
test maximum_byte_length_nonzero_number_returns_range_error_without_panicking ... ok
test maximum_byte_length_list_is_accepted_but_one_more_byte_is_rejected ... ok
test missing_or_extra_range_endpoints_are_invalid_syntax ... ok
test overlapping_ranges_and_duplicates_never_toggle_bits_off ... ok
test out_of_domain_endpoints_never_wrap_into_valid_bits ... ok
test oversized_input_takes_precedence_over_grammar_or_numeric_errors ... ok
test single_values_select_the_exact_bit_for_every_valid_value ... ok
test whole_token_grammar_errors_take_precedence_over_numeric_bounds ... ok
test signs_whitespace_and_foreign_digits_are_rejected ... ok
test descending_ranges_report_reversed_range_for_every_endpoint_pair ... ok
test all_singleton_pairs_form_a_union_independent_of_order_or_duplicates ... ok
test inclusive_ranges_match_a_membership_oracle_for_every_endpoint_pair ... ok
test generated_overlapping_ranges_match_a_set_union_oracle ... ok

test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s

TEST_EXIT=0

== STRICT SOURCE CLIPPY ==
    Checking selection_fixture v0.0.0 (/home/lewis/.agents/skills/local-gpu-coding/evals/runs/rust-pair-ntxkUl/gpu5090)
error: item in documentation is missing backticks
   --> src/lib.rs:117:13
    |
117 | /// Assumes validate_digits() has already been called.
    |             ^^^^^^^^^^^^^^^^^
    |
    = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#doc_markdown
    = note: `-D clippy::doc-markdown` implied by `-D clippy::pedantic`
    = help: to override `-D clippy::pedantic` add `#[allow(clippy::doc_markdown)]`
help: try
    |
117 - /// Assumes validate_digits() has already been called.
117 + /// Assumes `validate_digits()` has already been called.
    |

error: could not compile `selection_fixture` (lib) due to 1 previous error
CLIPPY_EXIT=101
```
