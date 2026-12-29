//! Kani harnesses for the GitLab review diff fragment bounds.
//!
//! `crates/scarlett-server/src/gitlab_group_review/fragment.rs` is included by
//! path, so the harnesses check the production arithmetic that
//! `diff::parse` uses to cut a patch into `BATCH_LIMIT`-sized fragments. This
//! package is standalone and outside the root Cargo workspace.

// Outside a Kani build the proofs are compiled out, so the included module has
// no users.
#![allow(dead_code)]

#[path = "../../../../crates/scarlett-server/src/gitlab_group_review/fragment.rs"]
mod fragment;

#[cfg(kani)]
mod proofs {
    use super::fragment::{fragment_len, next_fragment, BATCH_LIMIT};

    /// The half of the cut that the newline search starts at.
    fn half(boundary: usize) -> usize {
        boundary / 2
    }

    /// Length of `rest[half(boundary)..boundary]`, the slice `rfind` searches,
    /// so a newline index in it is below this.
    fn searched(boundary: usize) -> usize {
        boundary - half(boundary)
    }

    /// No fragment may exceed the byte budget or the patch it came from, whatever
    /// the UTF-8 boundary and newline search worked out.
    #[kani::proof]
    fn fragment_len_never_exceeds_the_batch_limit_or_the_patch() {
        let rest_len: usize = kani::any();
        let boundary: usize = kani::any();
        let relative: Option<usize> = kani::any();

        kani::assume(boundary <= rest_len.min(BATCH_LIMIT));
        if let Some(newline) = relative {
            // A newline index is only reported inside the searched slice.
            kani::assume(newline < searched(boundary));
        }

        let n = fragment_len(rest_len, boundary, relative);

        assert!(n <= BATCH_LIMIT);
        assert!(n <= rest_len);
        assert!(n <= boundary);
    }

    /// Without a newline in the second half the cut is the UTF-8 boundary,
    /// which is the byte budget for any patch longer than it.
    #[kani::proof]
    fn fragment_len_is_the_boundary_without_a_newline() {
        let rest_len: usize = kani::any();
        let boundary: usize = kani::any();
        kani::assume(boundary <= rest_len.min(BATCH_LIMIT));

        assert_eq!(fragment_len(rest_len, boundary, None), boundary);
    }

    /// A newline in the second half moves the cut back to just after that
    /// newline, which never leaves the second half and never adds bytes.
    #[kani::proof]
    fn fragment_len_newline_cut_keeps_the_second_half() {
        let boundary: usize = kani::any();
        let newline: usize = kani::any();
        kani::assume(boundary > 0 && boundary <= BATCH_LIMIT);
        kani::assume(newline < searched(boundary));

        let n = fragment_len(boundary + 1, boundary, Some(newline));

        // The cut lands just after the newline, i.e. at its absolute offset + 1.
        assert_eq!(n, half(boundary) + newline + 1);
        assert!(n > half(boundary));
        assert!(n <= boundary);
    }

    /// Exact boundaries of the production budget: at the limit nothing is cut,
    /// one byte past it the cut is the limit.
    #[kani::proof]
    fn fragment_len_budget_edges() {
        assert_eq!(fragment_len(1, 1, None), 1);
        assert_eq!(fragment_len(BATCH_LIMIT, BATCH_LIMIT, None), BATCH_LIMIT);
        assert_eq!(
            fragment_len(BATCH_LIMIT + 1, BATCH_LIMIT, None),
            BATCH_LIMIT
        );
        assert_eq!(
            fragment_len(BATCH_LIMIT + 1, BATCH_LIMIT, Some(0)),
            half(BATCH_LIMIT) + 1
        );
        assert_eq!(
            fragment_len(BATCH_LIMIT + 1, BATCH_LIMIT, Some(searched(BATCH_LIMIT) - 1)),
            BATCH_LIMIT
        );
    }

    /// A patch shorter than the budget is one fragment, unchanged.
    #[kani::proof]
    fn next_fragment_short_patch_is_the_whole_patch() {
        let rest = "diff --git a/f b/f\n@@ -1 +1 @@\n-old\n+new\n";
        let part = next_fragment(rest);
        assert_eq!(part.len(), rest.len());
        assert_eq!(part, rest);
    }

    /// A short patch is never cut, whatever its characters and length: the
    /// cut only applies past `BATCH_LIMIT`. To stay inside a tractable bound
    /// without any `unsafe`, the patch is a symbolic prefix of a static
    /// mixed-width UTF-8 string: the prefix is taken by character count, so
    /// it always ends on a character boundary and includes all 1-4 byte widths,
    /// `next_fragment` runs `floor_char_boundary` on it. The `BATCH_LIMIT`
    /// threshold itself is covered by the `fragment_len` harnesses, not by
    /// this bounded construction. (Earlier versions built a symbolic
    /// `String` or validated a symbolic byte buffer with `from_utf8`; both
    /// exhausted resources at this size.)
    #[kani::proof]
    #[kani::unwind(5)]
    fn next_fragment_short_symbolic_patch_is_never_cut() {
        const MIXED: &str = "a\u{e9}\u{20ac}\u{1d11e}";

        let chars: usize = kani::any();
        kani::assume(chars <= 4);

        let mut end = 0usize;
        for (i, (offset, ch)) in MIXED.char_indices().enumerate() {
            if i == chars {
                break;
            }
            end = offset + ch.len_utf8();
        }
        assert!(end <= MIXED.len());

        // `end` is the byte offset just past a whole character, so this is a
        // character boundary; the safe slice panics only if it is not.
        let rest = &MIXED[..end];
        assert!(rest.len() < BATCH_LIMIT);

        let part = next_fragment(rest);

        // Same length and same start pointer means the same string, so no
        // symbolic `memcmp` over the buffer is needed.
        assert_eq!(part.len(), rest.len());
        assert_eq!(part.as_ptr(), rest.as_ptr());
    }
}

#[cfg(test)]
mod tests {
    use super::fragment::{next_fragment, BATCH_LIMIT};

    /// A repeated mixed-width short patch is one fragment, unchanged: the
    /// concrete complement to the bounded symbolic short-patch proof.
    #[test]
    fn next_fragment_short_mixed_width_patch_is_whole_patch() {
        let rest = "a\u{e9}\u{20ac}\u{1d11e}".repeat(8);
        assert!(rest.len() < BATCH_LIMIT);
        assert_eq!(next_fragment(&rest), rest.as_str());
    }

    /// The concrete long multibyte case: a patch past the budget, of three-
    /// and four-byte characters, whose second half holds a newline is cut
    /// just after it, on a character boundary, within the budget. The
    /// newline sits at byte 30_003 (a multiple of 3, and 3 mod 4) so that
    /// both `boundary` (48_000) and `boundary / 2` (24_000) are character
    /// boundaries despite the one-byte newline shift. This walks concrete
    /// lengths, so it is a test rather than a symbolic proof.
    #[test]
    fn next_fragment_cuts_long_multibyte_patch_after_newline() {
        let mut rest = "\u{20ac}".repeat(10_001);
        rest.push('\n');
        rest.push_str(&"\u{1d11e}".repeat(12_001));
        assert_eq!(rest.len(), 30_003 + 1 + 48_004);
        assert!(rest.len() > BATCH_LIMIT);

        let part = next_fragment(&rest);

        assert_eq!(part.len(), 30_004);
        assert_eq!(part.as_bytes()[30_003], b'\n');
        assert!(part.len() <= BATCH_LIMIT);
        assert!(rest.is_char_boundary(part.len()));
        assert_eq!(part, &rest[..30_004]);
    }
}
