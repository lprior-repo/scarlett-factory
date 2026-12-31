//! Bounds calculation for cutting a diff patch into fragments.
//!
//! Kept in its own module so the arithmetic can be included by path from the
//! standalone Kani package in `verification/kani/gitlab-review` without
//! pulling in the parser.

/// Byte budget for one fragment and for one batch, mirroring `chunks`' default
/// in the Python helper.
pub(super) const BATCH_LIMIT: usize = 48_000;

/// Length of the next fragment to cut from a patch with `rest_len` bytes left.
///
/// `boundary` is `rest.floor_char_boundary(rest_len.min(BATCH_LIMIT))`, i.e. the
/// cut snapped down to a UTF-8 boundary, and `newline` is the offset of the last
/// newline in `rest[boundary / 2..boundary]` when the patch continues past the
/// cut. The result therefore never exceeds [`BATCH_LIMIT`] bytes or the patch
/// itself, and when it backs off to a newline it keeps at least the second half.
pub(super) fn fragment_len(rest_len: usize, boundary: usize, newline: Option<usize>) -> usize {
    let mut n = rest_len.min(BATCH_LIMIT);
    n = boundary.min(n);
    if n < rest_len {
        if let Some(newline) = newline {
            n = n / 2 + newline + 1;
        }
    }
    n
}

/// Cut the next fragment from `rest`: at most [`BATCH_LIMIT`] bytes, on a
/// UTF-8 boundary, preferring the last newline in the second half when the
/// patch continues past the cut.
pub(super) fn next_fragment(rest: &str) -> &str {
    let boundary = rest.floor_char_boundary(rest.len().min(BATCH_LIMIT));
    let newline = if boundary < rest.len() {
        rest[boundary / 2..boundary].rfind('\n')
    } else {
        None
    };
    &rest[..fragment_len(rest.len(), boundary, newline)]
}
