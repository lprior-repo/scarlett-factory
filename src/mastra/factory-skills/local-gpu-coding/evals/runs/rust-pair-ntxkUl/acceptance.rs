use selection_fixture::{ParseError, parse_selection};

#[test]
fn single_values_select_the_exact_bit_for_every_valid_value() {
    // Given every domain value, when parsed, then only that bit is set.
    for bit in 0..64 {
        assert_eq!(parse_selection(&bit.to_string()), Ok(1_u64 << bit));
    }
}

#[test]
fn inclusive_ranges_match_a_membership_oracle_for_every_endpoint_pair() {
    // Given every ascending pair, compare against set membership, not parser logic.
    for start in 0..64 {
        for end in start..64 {
            let expected = (0..64)
                .filter(|bit| (start..=end).contains(bit))
                .fold(0_u64, |mask, bit| mask | (1_u64 << bit));
            let input = format!("{start}-{end}");
            assert_eq!(parse_selection(&input), Ok(expected), "{input}");
        }
    }
}

#[test]
fn descending_ranges_report_reversed_range_for_every_endpoint_pair() {
    // Given every descending pair, no partial/empty selection is accepted.
    for start in 1..64 {
        for end in 0..start {
            let input = format!("{start}-{end}");
            assert_eq!(
                parse_selection(&input),
                Err(ParseError::ReversedRange),
                "{input}"
            );
        }
    }
}

#[test]
fn all_singleton_pairs_form_a_union_independent_of_order_or_duplicates() {
    // Given every singleton pair, verify both orderings and duplicate behavior.
    for first in 0..64 {
        for second in 0..64 {
            let input = format!("{first},{second}");
            assert_eq!(
                parse_selection(&input),
                Ok((1_u64 << first) | (1_u64 << second)),
                "{input}"
            );
        }
    }
}

#[test]
fn overlapping_ranges_and_duplicates_never_toggle_bits_off() {
    // Given overlapping selections, when parsed, then the union is exact.
    assert_eq!(parse_selection("1-3,2-5,3,1-3"), Ok(0x3e));
    assert_eq!(parse_selection("63,63,62-63"), Ok(0xc000_0000_0000_0000));
    assert_eq!(parse_selection("0,2-4,63"), Ok(0x8000_0000_0000_001d));
}

#[test]
fn full_width_range_includes_both_machine_word_boundaries() {
    // Given a 64-bit-wide range, avoid shifting by the word width.
    assert_eq!(parse_selection("0-63"), Ok(u64::MAX));
    assert_eq!(parse_selection("63-63"), Ok(0x8000_0000_0000_0000));
    assert_eq!(parse_selection("0-0"), Ok(1));
}

#[test]
fn decimal_leading_zeros_are_accepted_without_changing_selection() {
    // Given zero-padded endpoints, parse decimal rather than octal or fixed width.
    assert_eq!(
        parse_selection("000,00063,001-003"),
        Ok(0x8000_0000_0000_000f)
    );
    assert_eq!(parse_selection("00-002"), Ok(7));
    assert_eq!(parse_selection("0008"), Ok(256));
}

#[test]
fn an_empty_input_has_its_own_error() {
    // Given no bytes, then the error distinguishes absence from malformed syntax.
    assert_eq!(parse_selection(""), Err(ParseError::Empty));
}

#[test]
fn empty_comma_tokens_are_invalid_syntax() {
    // Given missing list entries, never silently discard them.
    for input in [",", ",0", "0,", "0,,1", ",,", "0-63,"] {
        assert_eq!(
            parse_selection(input),
            Err(ParseError::InvalidSyntax),
            "{input:?}"
        );
    }
}

#[test]
fn missing_or_extra_range_endpoints_are_invalid_syntax() {
    // Given malformed ranges, grammar is not relaxed to extract valid fragments.
    for input in ["-", "-1", "1-", "1--2", "1-2-3", "0---63", "--0"] {
        assert_eq!(
            parse_selection(input),
            Err(ParseError::InvalidSyntax),
            "{input:?}"
        );
    }
}

#[test]
fn signs_whitespace_and_foreign_digits_are_rejected() {
    // Given non-grammar characters, never trim or use Unicode digit conversion.
    for input in [
        "+1", " 1", "1 ", "1, 2", "1\t", "1\n", "１", "١", "1−2", "1–2", "1\0", "0x1", "1_0",
    ] {
        assert_eq!(
            parse_selection(input),
            Err(ParseError::InvalidSyntax),
            "{input:?}"
        );
    }
}

#[test]
fn out_of_domain_endpoints_never_wrap_into_valid_bits() {
    // Given out-of-range numbers in either endpoint, reject rather than truncate.
    for input in [
        "64",
        "65",
        "255",
        "256",
        "65536",
        "0-64",
        "64-0",
        "63-64",
        "999999999999999999999999999999999999999999999999999",
    ] {
        assert_eq!(
            parse_selection(input),
            Err(ParseError::OutOfRange),
            "{input:?}"
        );
    }
}

#[test]
fn maximum_byte_length_all_zero_number_is_still_valid() {
    // Given 256 zero digits, numeric conversion must not reject by digit count.
    assert_eq!(parse_selection(&"0".repeat(256)), Ok(1));
    assert_eq!(
        parse_selection(&format!("{}63", "0".repeat(254))),
        Ok(1_u64 << 63)
    );
}

#[test]
fn maximum_byte_length_nonzero_number_returns_range_error_without_panicking() {
    // Given 256 nines, numeric overflow is a typed domain failure.
    assert_eq!(
        parse_selection(&"9".repeat(256)),
        Err(ParseError::OutOfRange)
    );
}

#[test]
fn maximum_byte_length_list_is_accepted_but_one_more_byte_is_rejected() {
    // Given inputs immediately around the length boundary, enforce bytes exactly.
    let exact = format!("{}63", "0,".repeat(127));
    assert_eq!(exact.len(), 256);
    assert_eq!(parse_selection(&exact), Ok(1 | (1_u64 << 63)));
    assert_eq!(
        parse_selection(&format!("{}0", "0,".repeat(128))),
        Err(ParseError::TooLong)
    );
}

#[test]
fn oversized_input_takes_precedence_over_grammar_or_numeric_errors() {
    // Given invalid oversized data, length validation runs before token parsing.
    for input in [
        "0".repeat(257),
        "?".repeat(257),
        "9".repeat(257),
        "🦀".repeat(65),
    ] {
        assert_eq!(parse_selection(&input), Err(ParseError::TooLong));
    }
    assert_eq!(
        parse_selection(&"🦀".repeat(64)),
        Err(ParseError::InvalidSyntax)
    );
}

#[test]
fn whole_token_grammar_errors_take_precedence_over_numeric_bounds() {
    // Given both syntax and value errors within a token, syntax wins.
    for input in [
        "64x",
        "64-foo",
        "64-0-1",
        "999999999999999999999x",
        "999999999999999999999-",
        "0-999999999999999999999x",
    ] {
        assert_eq!(
            parse_selection(input),
            Err(ParseError::InvalidSyntax),
            "{input:?}"
        );
    }
}

#[test]
fn leftmost_token_error_wins_without_global_grammar_rescanning() {
    // Given distinct errors in different tokens, return the first token's error.
    assert_eq!(parse_selection("64,?"), Err(ParseError::OutOfRange));
    assert_eq!(parse_selection("?,64"), Err(ParseError::InvalidSyntax));
    assert_eq!(parse_selection("4-3,64"), Err(ParseError::ReversedRange));
    assert_eq!(parse_selection("0,64,?"), Err(ParseError::OutOfRange));
    assert_eq!(parse_selection("0-63,?"), Err(ParseError::InvalidSyntax));
}

#[test]
fn bounds_checking_precedes_descending_range_detection() {
    // Given descending pairs with invalid endpoints, range bounds take priority.
    assert_eq!(parse_selection("64-0"), Err(ParseError::OutOfRange));
    assert_eq!(
        parse_selection("999999999999999999999-1"),
        Err(ParseError::OutOfRange)
    );
}

#[test]
fn every_ascii_non_digit_is_rejected_inside_a_numeric_token() {
    // Given each ASCII byte outside decimal digits, suffixing it cannot form a token.
    for byte in 0_u8..=127 {
        if !byte.is_ascii_digit() {
            let input = format!("12{}3", char::from(byte));
            let expected = match byte {
                b',' => Ok((1_u64 << 12) | (1_u64 << 3)),
                b'-' => Err(ParseError::ReversedRange),
                _ => Err(ParseError::InvalidSyntax),
            };
            assert_eq!(parse_selection(&input), expected, "{input:?}");
        }
    }
}

#[test]
fn generated_overlapping_ranges_match_a_set_union_oracle() {
    // Given deterministic endpoint tuples, oracle uses membership over 64 elements.
    for case in 0_u32..10_000 {
        let a = (case.wrapping_mul(17).wrapping_add(3)) % 64;
        let b = (case.wrapping_mul(31).wrapping_add(case / 64)) % 64;
        let c = (case.wrapping_mul(47).wrapping_add(case / 17)) % 64;
        let d = (case.wrapping_mul(53).wrapping_add(case / 7)) % 64;
        let first = a.min(b)..=a.max(b);
        let second = c.min(d)..=c.max(d);
        let expected = (0..64)
            .filter(|bit| first.contains(bit) || second.contains(bit))
            .fold(0_u64, |mask, bit| mask | (1_u64 << bit));
        let input = format!(
            "{}-{},{}-{}",
            first.start(),
            first.end(),
            second.start(),
            second.end()
        );
        assert_eq!(
            parse_selection(&input),
            Ok(expected),
            "case {case}: {input}"
        );
    }
}
